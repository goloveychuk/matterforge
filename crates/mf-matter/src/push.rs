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

/// The version in a signed `MFFW` or `MFOT`.
fn payload_version(payload: &[u8]) -> Result<u32> {
    match mf_bundle::detect_payload(payload) {
        Some(PayloadKind::Firmware | PayloadKind::Combo) => {
            Ok(mf_bundle::decode_envelope(payload)?.header.ota_seq)
        }
        _ => bail!("not a signed update: expected combo.mfot or firmware.mffw"),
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
        let delta = self
            .delta(node, payload)
            .filter(|delta| delta.len() < payload.len())
            .map(|delta| mf_bundle::pack_matter_ota(&delta, &options))
            .transpose()?;
        let mut file = [0; 16];
        self.crypto.rand()?.fill_bytes(&mut file);
        pushes.start(
            Offer {
                node,
                vendor_id: status.vendor_id,
                product_id: status.product_id,
                version,
                image,
                delta,
            },
            file,
        )
    }

    /// Only for firmware that takes one: an older one would refuse it, and not ask for anything else until it restarts.
    fn delta(&self, node: NodeId, payload: &[u8]) -> Option<Vec<u8>> {
        let base = self.store.firmware(node)?;
        if !mf_bundle::takes_delta(&base) {
            return None;
        }
        let delta = mf_bundle::make_delta(&base, payload);
        delta
            .inspect_err(|e| log::warn!("no delta for device {node}: {e}"))
            .ok()
    }

    /// `payload`: what was offered.
    pub async fn follow(&self, pushes: &Pushes, id: PushId, trial: StdDuration, payload: &[u8]) {
        if let Err(e) = self.try_follow(pushes, id, trial).await {
            pushes.set(id, PushState::Failed(format!("{e:#}")));
        }
        let (Some(PushState::Done), Some((node, _))) = (pushes.state(id), pushes.target(id)) else {
            return;
        };
        let firmware = mf_bundle::decode_envelope(payload).map(|d| d.firmware);
        let stored = firmware
            .map_err(anyhow::Error::from)
            .and_then(|firmware| self.store.set_firmware(node, &firmware));
        if let Err(e) = stored {
            log::warn!("the next update of device {node} cannot be a delta: {e:#}");
        }
    }

    async fn try_follow(&self, pushes: &Pushes, id: PushId, trial: StdDuration) -> Result<()> {
        let (node, version) = pushes.target(id).context("unknown push")?;
        let state = || pushes.state(id).unwrap_or(PushState::Done);
        let waiting = || state() == PushState::WaitingForDevice;

        let mut running;
        loop {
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
                if pushes.stalled(id) && !pushes.send_whole(id) {
                    bail!("the device went silent after the download");
                }
                Timer::after(POLL).await;
            }
            if waiting() {
                continue;
            }
            if state().is_final() {
                return Ok(());
            }

            // It reports as soon as it runs the new version. If that does not reach us, which is up to the firewall of
            // this computer, we ask: by then it has restarted, or never will, because it refused the image.
            running = version;
            if !until(REPORTS_WITHIN, || pushes.confirmed(id)).await {
                running = self.installed_version(node, version).await?;
            }
            // A small delta is one block: the device has confirmed it before it sees that it is for other firmware
            if running == version || !pushes.send_whole(id) {
                break;
            }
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

    /// What a device runs once it is done with the update: to unpack a delta takes it half a minute.
    async fn installed_version(&self, node: NodeId, wanted: u32) -> Result<u32> {
        let start = Instant::now();
        loop {
            let running = self.running_version(node).await?;
            let busy = running != wanted && self.updating(node).await.unwrap_or(true);
            if !busy || start.elapsed() > RETURNS_WITHIN {
                return Ok(running);
            }
            Timer::after(Duration::from_secs(5)).await;
        }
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
