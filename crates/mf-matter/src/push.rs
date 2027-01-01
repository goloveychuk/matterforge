//! Following an update from the announcement to the point where the new version has proved itself.

use std::time::Duration as StdDuration;

use anyhow::{bail, Context as _, Result};
use mf_bundle::{MatterOtaOptions, PayloadKind};
use rs_matter::crypto::{Crypto, Rng as _};
use rs_matter::utils::timers::{Duration, Instant, Timer};

use crate::devices::Ctx;
use crate::provider::{Offer, Pushes};
use crate::{NodeId, PushId, PushState};

const POLL: Duration = Duration::from_millis(200);
const ANNOUNCEMENTS: u32 = 3;
/// From an announcement to the first question. The device starts within a second or two.
const ASKS_WITHIN: Duration = Duration::from_secs(45);
/// Checking and installing the image, restarting, and joining the network again.
const REPORTS_WITHIN: Duration = Duration::from_secs(45);
/// For a device that takes longer, or restarts once more to go back to the old version.
const RETURNS_WITHIN: Duration = Duration::from_secs(180);

/// The version in a signed `MTLG`, `MFFW` or `MFOT`.
fn payload_version(payload: &[u8]) -> Result<u32> {
    match mf_bundle::detect_payload(payload) {
        Some(PayloadKind::Logic) => {
            let seq = mf_bundle::decode_bundle(payload)?.header.bundle_seq;
            u32::try_from(seq).with_context(|| format!("sequence {seq} is too large for an update"))
        }
        Some(PayloadKind::Firmware | PayloadKind::Combo) => {
            Ok(mf_bundle::decode_envelope(payload)?.header.ota_seq)
        }
        None => bail!("not a signed update: expected logic.lbc, firmware.mffw or combo.mfot"),
    }
}

impl<C: Crypto> Ctx<'_, C> {
    /// Offers `payload` to a device, once it is clear that the device can take it. [`Ctx::follow`] does the rest.
    pub async fn offer(&self, pushes: &Pushes, node: NodeId, payload: &[u8]) -> Result<PushId> {
        let version = payload_version(payload)?;
        let status = self.status(node).await?;
        if version <= status.version {
            bail!(
                "the device runs version {} and only accepts newer ones, not {version}",
                status.version
            );
        }
        if status.updating {
            bail!(
                "the device is busy with another update. If none is running, its firmware is an older one that gets stuck \
                 after an update that it refused: restart it"
            );
        }
        // The header has the ids the device reports, which are not those of the project
        let options = MatterOtaOptions::new(
            status.vendor_id,
            status.product_id,
            version,
            &version.to_string(),
        );
        let image = mf_bundle::pack_matter_ota(payload, &options)?;
        let mut file = [0; 16];
        self.crypto.rand()?.fill_bytes(&mut file);
        pushes.start(
            Offer {
                node,
                vendor_id: status.vendor_id,
                product_id: status.product_id,
                version,
                image,
            },
            file,
        )
    }

    pub async fn follow(&self, pushes: &Pushes, id: PushId, trial: StdDuration) {
        if let Err(e) = self.try_follow(pushes, id, trial).await {
            pushes.set(id, PushState::Failed(format!("{e:#}")));
        }
    }

    async fn try_follow(&self, pushes: &Pushes, id: PushId, trial: StdDuration) -> Result<()> {
        let (node, version) = pushes.target(id).context("unknown push")?;
        let state = || pushes.state(id).unwrap_or(PushState::Done);
        let waiting = || state() == PushState::WaitingForDevice;

        for _ in 0..ANNOUNCEMENTS {
            self.announce_update(node).await?;
            if until(ASKS_WITHIN, || !waiting()).await {
                break;
            }
            log::warn!("device {node} did not ask for its update");
        }
        if waiting() {
            bail!("the device was told about the update, but did not ask for it");
        }

        while matches!(state(), PushState::Downloading { .. }) {
            if pushes.stalled(id) {
                bail!("the device went silent after the download");
            }
            Timer::after(POLL).await;
        }
        if state().is_final() {
            return Ok(());
        }

        // It reports as soon as it runs the new version. If that does not reach us, which is up to the firewall of this
        // computer, we ask: by then it has restarted, or never will, because it refused the image.
        let mut running = version;
        if !until(REPORTS_WITHIN, || pushes.confirmed(id)).await {
            running = self.running_version(node).await?;
        }
        // It can still go back while the new version is on trial
        if running == version {
            pushes.set(id, PushState::Checking);
            Timer::after(Duration::from_millis(trial.as_millis() as u64)).await;
            running = self.running_version(node).await?;
        }
        pushes.set(
            id,
            if running == version {
                PushState::Done
            } else {
                PushState::RolledBack { running }
            },
        );
        Ok(())
    }

    /// Of a device that may be restarting.
    async fn running_version(&self, node: NodeId) -> Result<u32> {
        let start = Instant::now();
        loop {
            match self.version(node).await {
                Ok(running) => return Ok(running),
                Err(e) if start.elapsed() > RETURNS_WITHIN => {
                    return Err(e.context("the device installed the update, but did not come back"))
                }
                Err(e) => log::warn!("{e:#}"),
            }
            Timer::after(Duration::from_secs(5)).await;
        }
    }
}

/// Whether `done` within `limit`.
async fn until(limit: Duration, done: impl Fn() -> bool) -> bool {
    let start = Instant::now();
    while !done() {
        if start.elapsed() > limit {
            return false;
        }
        Timer::after(POLL).await;
    }
    true
}
