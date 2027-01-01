//! The device's side of an update. Matter has no push: we announce an update, then the device asks what there is,
//! downloads it, asks whether to install it, and reports back once it runs it.
//!
//! Which image a device gets is decided by the node that asks, not by its product id: all our devices have the same.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use anyhow::{bail, Result};
use rs_matter::bdx::{BdxHandler, BdxResponder};
use rs_matter::dm::clusters::ota_prov::{
    BdxBuffer, ClusterAsyncHandler as _, OtaApplyOutcome, OtaBdxHandler, OtaImageMeta, OtaImages,
    OtaImagesRegistry, OtaProviderHandler, OtaQueryOutcome, OtaRequestorId,
};
use rs_matter::error::{Error, ErrorCode};
use rs_matter::utils::futures::{select, Either};
use rs_matter::utils::storage::pooled::PooledBuffers;
use rs_matter::utils::timers::{Duration as Ticks, Timer};

use crate::{NodeId, PushId, PushState};

pub(crate) const PROVIDER_ENDPOINT: u16 = 0;
pub(crate) const PROVIDER_CLUSTER: u32 = OtaProviderHandler::<Provider>::CLUSTER.id;

/// Downloads at the same time. Each also keeps one of the responder's handlers.
pub(crate) const DOWNLOADS: usize = 4;
pub(crate) type DownloadBuffers = PooledBuffers<BdxBuffer, DOWNLOADS>;

/// A device that is silent for this long is not coming back: a lost message is repeated for some 15 seconds.
const STALLED: Duration = Duration::from_secs(90);

struct Push {
    node: NodeId,
    vendor_id: u16,
    product_id: u16,
    version: u32,
    /// Random, because any device of the fabric may open a download: only the one that was told can name the image.
    file: String,
    image: Arc<[u8]>,
    /// The whole update, if `image` is a delta: for a device that does not take that.
    whole: Option<Arc<[u8]>>,
    /// Bytes of `image` and of the whole update
    size: (usize, usize),
    state: PushState,
    /// The device's last sign of life
    seen: Instant,
    /// The device says that it runs the new version
    confirmed: bool,
}

/// What to offer to whom, and how far it is. Shared by the devices, the task that follows a push, and the user.
#[derive(Default)]
pub(crate) struct Pushes(Mutex<BTreeMap<PushId, Push>>);

pub(crate) struct Offer {
    pub node: NodeId,
    pub vendor_id: u16,
    pub product_id: u16,
    pub version: u32,
    pub image: Vec<u8>,
    pub delta: Option<Vec<u8>>,
}

impl Pushes {
    /// `file` must be impossible to guess.
    pub fn start(&self, offer: Offer, file: [u8; 16]) -> Result<PushId> {
        let mut pushes = self.lock();
        if pushes
            .values()
            .any(|p| p.node == offer.node && !p.state.is_final())
        {
            bail!("an update of this device is already under way");
        }
        let id = pushes.last_key_value().map_or(1, |(id, _)| id + 1);
        let whole: Arc<[u8]> = offer.image.into();
        let delta: Option<Arc<[u8]>> = offer.delta.map(Into::into);
        pushes.insert(
            id,
            Push {
                node: offer.node,
                vendor_id: offer.vendor_id,
                product_id: offer.product_id,
                version: offer.version,
                file: hex::encode(file),
                size: (delta.as_ref().unwrap_or(&whole).len(), whole.len()),
                whole: delta.is_some().then(|| whole.clone()),
                image: delta.unwrap_or(whole),
                state: PushState::WaitingForDevice,
                seen: Instant::now(),
                confirmed: false,
            },
        );
        Ok(id)
    }

    pub fn state(&self, id: PushId) -> Option<PushState> {
        self.lock().get(&id).map(|p| p.state.clone())
    }

    pub fn size_of(&self, id: PushId) -> Option<(usize, usize)> {
        self.lock().get(&id).map(|p| p.size)
    }

    /// The device, and the version it gets.
    pub fn target(&self, id: PushId) -> Option<(NodeId, u32)> {
        self.lock().get(&id).map(|p| (p.node, p.version))
    }

    pub fn confirmed(&self, id: PushId) -> bool {
        self.lock().get(&id).is_some_and(|p| p.confirmed)
    }

    /// Whether the device has not been heard of for too long.
    pub fn stalled(&self, id: PushId) -> bool {
        self.lock()
            .get(&id)
            .is_none_or(|p| p.seen.elapsed() > STALLED)
    }

    /// Starts over with the whole update, if it was a delta that the device did not take.
    pub fn send_whole(&self, id: PushId) -> bool {
        let mut pushes = self.lock();
        pushes.get_mut(&id).is_some_and(Push::send_whole)
    }

    /// A push that is over stays over.
    pub fn set(&self, id: PushId, state: PushState) {
        if let Some(push) = self.lock().get_mut(&id).filter(|p| !p.state.is_final()) {
            push.set(state);
        }
    }

    fn query(&self, node: NodeId, vendor_id: u16, product_id: u16, running: u32) -> Option<Query> {
        let mut pushes = self.lock();
        let push = pushes.values_mut().find(|p| {
            p.node == node
                && matches!(
                    p.state,
                    PushState::WaitingForDevice | PushState::Downloading { .. }
                )
                && (p.vendor_id, p.product_id) == (vendor_id, product_id)
                && p.version > running
        })?;
        push.seen = Instant::now();
        Some(Query {
            version: push.version,
            file: push.file.clone(),
        })
    }

    fn size(&self, file: &[u8]) -> Option<u64> {
        find(&mut self.lock(), file).map(|p| p.image.len() as u64)
    }

    fn read(&self, file: &[u8], offset: u64, buf: &mut [u8]) -> Result<usize, Error> {
        let image = {
            let mut pushes = self.lock();
            let push = find(&mut pushes, file).ok_or(ErrorCode::NotFound)?;
            push.seen = Instant::now();
            let percent = (offset * 100 / push.image.len().max(1) as u64).min(100) as u8;
            push.set(PushState::Downloading { percent });
            push.image.clone()
        };
        let rest = usize::try_from(offset)
            .ok()
            .and_then(|offset| image.get(offset..))
            .unwrap_or_default();
        let len = rest.len().min(buf.len());
        buf[..len].copy_from_slice(&rest[..len]);
        Ok(len)
    }

    /// The download ended before the end of the image.
    fn stopped(&self, file: &[u8], silent: bool) {
        let mut pushes = self.lock();
        let Some(push) = find(&mut pushes, file) else {
            return;
        };
        if push.send_whole() {
            return;
        }
        let percent = match push.state {
            PushState::Downloading { percent } => percent,
            _ => 0,
        };
        push.set(PushState::Failed(if silent {
            format!("the device went silent at {percent}% of the download")
        } else {
            format!(
                "the device stopped the download at {percent}%: it refused the image, for example because it was signed \
                 with another key or built for another device"
            )
        }));
    }

    fn may_install(&self, node: NodeId, version: u32) -> bool {
        let mut pushes = self.lock();
        let Some(push) = pushes.values_mut().find(|p| {
            p.node == node
                && p.version == version
                && matches!(
                    p.state,
                    PushState::Downloading { .. } | PushState::Installing
                )
        }) else {
            return false;
        };
        push.seen = Instant::now();
        push.set(PushState::Installing);
        true
    }

    fn installed(&self, node: NodeId, version: u32) {
        let mut pushes = self.lock();
        for push in pushes.values_mut() {
            if push.node == node && push.version == version && !push.state.is_final() {
                push.confirmed = true;
            }
        }
    }

    fn lock(&self) -> MutexGuard<'_, BTreeMap<PushId, Push>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl Push {
    fn send_whole(&mut self) -> bool {
        let Some(whole) = self.whole.take() else {
            return false;
        };
        log::info!("device {} did not take the delta", self.node);
        self.image = whole;
        self.size.0 = self.size.1;
        self.set(PushState::WaitingForDevice);
        true
    }

    fn set(&mut self, state: PushState) {
        if state.is_final() {
            self.image = Arc::default();
            self.whole = None;
        }
        self.state = state;
    }
}

struct Query {
    version: u32,
    file: String,
}

/// The unfinished push of this file.
fn find<'a>(pushes: &'a mut BTreeMap<PushId, Push>, file: &[u8]) -> Option<&'a mut Push> {
    pushes
        .values_mut()
        .find(|p| p.file.as_bytes() == file && !p.state.is_final())
}

/// [`Pushes`], as rs-matter asks for them.
#[derive(Clone, Copy)]
pub(crate) struct Provider<'a>(pub &'a Pushes);

impl OtaImagesRegistry for Provider<'_> {
    async fn query<'b>(
        &self,
        requestor: OtaRequestorId,
        vendor_id: u16,
        product_id: u16,
        current_version: u32,
        _requestor_can_consent: bool,
        buf: &'b mut [u8],
    ) -> OtaQueryOutcome<'b> {
        let node = requestor.node_id;
        let Some(offer) = self.0.query(node, vendor_id, product_id, current_version) else {
            log::info!("device {node} asked for an update, there is none for it");
            return OtaQueryOutcome::NotAvailable;
        };
        log::info!("device {node} is offered version {}", offer.version);
        // 32 + 10 of the 192 bytes there are at least
        let version = offer.version.to_string();
        let (file, rest) = buf.split_at_mut(offer.file.len());
        file.copy_from_slice(offer.file.as_bytes());
        let version_str = &mut rest[..version.len()];
        version_str.copy_from_slice(version.as_bytes());
        let file: &'b [u8] = file;
        OtaQueryOutcome::Available(OtaImageMeta {
            version: offer.version,
            version_str: core::str::from_utf8(version_str).unwrap_or_default(),
            file_designator: core::str::from_utf8(file).unwrap_or_default(),
            // Not needed: the session tells which device it is, and it has one update at a time
            update_token: &file[..8],
            // The user started it
            user_consent_needed: false,
        })
    }

    async fn apply(
        &self,
        requestor: OtaRequestorId,
        _token: &[u8],
        version: u32,
    ) -> OtaApplyOutcome {
        let node = requestor.node_id;
        if self.0.may_install(node, version) {
            log::info!("device {node} installs version {version}");
            OtaApplyOutcome::Proceed { delay_secs: 0 }
        } else {
            log::warn!(
                "device {node} wants to install version {version}, which it was not offered"
            );
            OtaApplyOutcome::Discontinue
        }
    }

    async fn applied(&self, requestor: OtaRequestorId, _token: &[u8], version: u32) {
        log::info!("device {} now runs version {version}", requestor.node_id);
        self.0.installed(requestor.node_id, version);
    }
}

impl OtaImages for Provider<'_> {
    async fn size(&self, file: &[u8]) -> Option<u64> {
        self.0.size(file)
    }

    async fn read(&self, file: &[u8], offset: u64, buf: &mut [u8]) -> Result<usize, Error> {
        self.0.read(file, offset, buf)
    }
}

/// Serves the images, and notices when a device gives up on one.
pub(crate) struct Downloads<'a> {
    pushes: &'a Pushes,
    images: OtaBdxHandler<&'a DownloadBuffers, Provider<'a>>,
}

impl<'a> Downloads<'a> {
    pub fn new(pushes: &'a Pushes, buffers: &'a DownloadBuffers) -> Self {
        Self {
            pushes,
            images: OtaBdxHandler::new(buffers, Provider(pushes)),
        }
    }

    /// rs-matter waits for the next request of a device forever.
    async fn silence(&self, file: &[u8]) {
        loop {
            Timer::after(Ticks::from_secs(1)).await;
            let seen = find(&mut self.pushes.lock(), file).map(|p| p.seen.elapsed());
            if seen.is_none_or(|seen| seen > STALLED) {
                return;
            }
        }
    }
}

impl BdxHandler for Downloads<'_> {
    async fn handles(&self, responder: &BdxResponder<'_>) -> bool {
        self.images.handles(responder).await
    }

    async fn handle(&self, responder: BdxResponder<'_>) -> Result<(), Error> {
        let file = responder.fd().to_vec();
        match select(self.images.handle(responder), self.silence(&file)).await {
            Either::First(Ok(())) => Ok(()),
            Either::First(Err(e)) => {
                self.pushes.stopped(&file, e.is_peer_unresponsive());
                Err(e)
            }
            Either::Second(()) => {
                self.pushes.stopped(&file, true);
                Err(ErrorCode::RxTimeout.into())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn offer(node: NodeId) -> Offer {
        Offer {
            node,
            vendor_id: 1,
            product_id: 2,
            version: 5,
            image: b"0123456789".to_vec(),
            delta: None,
        }
    }

    #[test]
    fn a_device_gets_its_own_image_and_no_other() {
        let pushes = Pushes::default();
        pushes.start(offer(7), [7; 16]).unwrap();
        let id = pushes.start(offer(8), [8; 16]).unwrap();
        assert!(pushes.start(offer(8), [9; 16]).is_err(), "one at a time");

        assert!(pushes.query(9, 1, 2, 1).is_none(), "nothing for this one");
        assert!(pushes.query(8, 1, 3, 1).is_none(), "another product");
        assert!(pushes.query(8, 1, 2, 5).is_none(), "runs it already");
        let file = pushes.query(8, 1, 2, 4).unwrap().file.into_bytes();

        assert!(!pushes.may_install(8, 5), "nothing was downloaded");
        let mut buf = [0; 4];
        assert_eq!(pushes.read(&file, 8, &mut buf).unwrap(), 2);
        assert_eq!(&buf[..2], b"89");
        assert_eq!(
            pushes.state(id),
            Some(PushState::Downloading { percent: 80 })
        );
        assert_eq!(pushes.read(&file, 10, &mut buf).unwrap(), 0);
        assert!(pushes.read(b"8", 0, &mut buf).is_err());

        assert!(!pushes.may_install(7, 5), "it did not download anything");
        assert!(!pushes.may_install(8, 6), "not what was offered");
        assert!(pushes.may_install(8, 5));
        assert!(pushes.may_install(8, 5), "asks again if our answer is lost");
        pushes.installed(7, 5);
        assert!(!pushes.confirmed(id));
        pushes.installed(8, 5);
        assert!(pushes.confirmed(id));
    }

    #[test]
    fn a_device_that_does_not_take_a_delta_gets_the_whole_update() {
        let pushes = Pushes::default();
        let delta = Some(b"abc".to_vec());
        let id = pushes.start(Offer { delta, ..offer(7) }, [7; 16]).unwrap();
        assert_eq!(pushes.size_of(id), Some((3, 10)));
        let mut buf = [0; 16];
        let file = pushes.query(7, 1, 2, 4).unwrap().file.into_bytes();
        assert_eq!(pushes.read(&file, 0, &mut buf).unwrap(), 3);

        pushes.stopped(&file, false);
        assert_eq!(pushes.state(id), Some(PushState::WaitingForDevice));
        assert_eq!(pushes.size_of(id), Some((10, 10)));
        let file = pushes.query(7, 1, 2, 4).unwrap().file.into_bytes();
        assert_eq!(pushes.size(&file), Some(10));
        assert_eq!(pushes.read(&file, 0, &mut buf).unwrap(), 10);
        pushes.stopped(&file, false);
        assert!(matches!(pushes.state(id), Some(PushState::Failed(_))));
    }

    #[test]
    fn a_push_that_failed_is_over() {
        let pushes = Pushes::default();
        let id = pushes.start(offer(7), [7; 16]).unwrap();
        let file = pushes.query(7, 1, 2, 4).unwrap().file.into_bytes();
        pushes.read(&file, 5, &mut [0; 1]).unwrap();
        pushes.stopped(&file, false);
        let Some(PushState::Failed(why)) = pushes.state(id) else {
            panic!("{:?}", pushes.state(id));
        };
        assert!(why.contains("at 50%"), "{why}");

        assert!(pushes.query(7, 1, 2, 4).is_none());
        assert!(pushes.read(&file, 0, &mut [0; 1]).is_err());
        assert!(!pushes.may_install(7, 5));
        pushes.set(id, PushState::Done);
        assert_ne!(pushes.state(id), Some(PushState::Done));
        pushes.start(offer(7), [8; 16]).unwrap();
    }
}
