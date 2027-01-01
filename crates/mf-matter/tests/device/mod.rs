//! A device without hardware: a Matter node in its own thread, found over the real mDNS of this computer. It updates like
//! our firmware: it restarts into the new version, reports that, and can go back to the old one.
//!
//! The update loop follows rs-matter's `ota_requestor` example.

use core::future::Future;
use std::cell::Cell;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU16, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use rs_matter::bdx::BdxDownloadInitiator as _;
use rs_matter::crypto::{default_crypto, Crypto, CryptoSensitive, Digest as _, Rng as _};
use rs_matter::crypto::{CanonAeadKeyRef, CanonPkcSecretKeyRef};
use rs_matter::dm::clusters::basic_info::BasicInfoConfig;
use rs_matter::dm::clusters::ota_prov::{DownloadProtocolEnum, OtaApplyOutcome};
use rs_matter::dm::clusters::ota_req::{
    parse_bdx_url, ClusterHandler as _, OtaRequestorHandler, OtaState, Provider, Providers,
    OTA_MAX_BLOCK_SIZE,
};
use rs_matter::dm::devices::test::{DAC_PRIVKEY, TEST_DEV_ATT, TEST_DEV_DET};
use rs_matter::dm::devices::{DEV_TYPE_OTA_REQUESTOR, DEV_TYPE_ROOT_NODE};
use rs_matter::dm::endpoints::EthSysHandlerBuilder;
use rs_matter::dm::networks::SysNetifs;
use rs_matter::dm::{
    Async, Dataver, Endpoint, Handler, HandlerContext, MatchContext, Node, NonBlockingHandler,
    ReadContext, ReadReply,
};
use rs_matter::error::{Error, ErrorCode};
use rs_matter::im::{InteractionModel, InteractionModelState};
use rs_matter::ota::OtaImageHeader;
use rs_matter::pairing::BasicCommData;
use rs_matter::persist::DirKvBlobStore;
use rs_matter::respond::DefaultResponder;
use rs_matter::sc::ExchangeInitiator as _;
use rs_matter::transport::exchange::Exchange;
use rs_matter::transport::network::NoNetwork;
use rs_matter::transport::MatterBuffers;
use rs_matter::utils::futures::{select, select4};
use rs_matter::utils::init::InitMaybeUninit as _;
use rs_matter::utils::timers::{Duration, Timer};
use rs_matter::{clusters, devices, Matter};

#[path = "../../src/mdns.rs"]
mod mdns;
#[path = "../../src/udp.rs"]
mod udp;

use udp::Udp;

pub const PRODUCT_ID: u16 = 0x8000;

/// What the device does with the next update.
#[derive(Clone, Copy, PartialEq)]
pub enum Fate {
    Install,
    /// Stops the download, as our firmware does when the signature or the header is wrong.
    Refuse,
    /// Installs it, reports that, and goes back.
    RollBack,
}

struct Shared {
    fate: Fate,
    /// The payload of the last update that it downloaded completely.
    downloaded: Vec<u8>,
    /// What it runs, for deltas.
    firmware: Vec<u8>,
}

pub struct Device {
    /// 11 digits
    pub code: String,
    kind: u16,
    shared: Arc<Mutex<Shared>>,
    stop: async_channel::Sender<()>,
    thread: Option<JoinHandle<()>>,
    _dir: tempfile::TempDir,
}

struct Setup {
    dir: PathBuf,
    passcode: u32,
    discriminator: u16,
    product_name: String,
    identity: Option<Vec<u8>>,
}

/// Why the node stopped.
enum End {
    Stopped,
    /// `report`: tell the provider once it runs.
    Restart {
        version: u32,
        report: Option<Provider>,
    },
}

static DEVICES: AtomicU16 = AtomicU16::new(0);

impl Device {
    /// A device in pairing mode.
    pub fn start(product_name: &str) -> Self {
        // The first 4 of the 12 bits are all that 11 digits have
        let kind = DEVICES.fetch_add(1, Relaxed) % 16;
        Self::start_as(product_name, kind, std::time::Duration::ZERO)
    }

    /// One that the code of `self` fits too, by the digits that tell devices apart. It shows up after `delay`.
    pub fn start_lookalike(&self, product_name: &str, delay: std::time::Duration) -> Self {
        Self::start_as(product_name, self.kind, delay)
    }

    /// One that was flashed with an identity of [`mf_matter::Fabric::provision`], and that another app has just put on the
    /// network. It is not in pairing mode.
    pub fn start_provisioned(product_name: &str, identity: Vec<u8>) -> Self {
        let kind = DEVICES.fetch_add(1, Relaxed) % 16;
        Self::launch(
            product_name,
            kind,
            std::time::Duration::ZERO,
            Some(identity),
        )
    }

    fn start_as(product_name: &str, kind: u16, delay: std::time::Duration) -> Self {
        Self::launch(product_name, kind, delay, None)
    }

    fn launch(
        product_name: &str,
        kind: u16,
        delay: std::time::Duration,
        identity: Option<Vec<u8>>,
    ) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let mut rand = rand_core::UnwrapErr(getrandom::SysRng);
        // Not those of the examples: there may be a real one around
        let setup = Setup {
            dir: dir.path().to_path_buf(),
            passcode: 10_000_001 + rand.next_u32() % 1_000_000,
            discriminator: kind << 8 | (rand.next_u32() % 256) as u16,
            product_name: product_name.into(),
            identity,
        };
        let code = comm_data(&setup).compute_pairing_code().to_string();
        let shared = Arc::new(Mutex::new(Shared {
            fate: Fate::Install,
            downloaded: Vec::new(),
            firmware: Vec::new(),
        }));
        let (stop, stopped) = async_channel::bounded::<()>(1);
        let thread = std::thread::Builder::new()
            .name(product_name.into())
            .stack_size(16 << 20)
            .spawn({
                let shared = shared.clone();
                move || {
                    std::thread::sleep(delay);
                    let (mut version, mut report, mut port) = (1, None, 0);
                    while let End::Restart {
                        version: next,
                        report: to,
                    } = run(&setup, version, report, &mut port, &shared, &stopped).unwrap()
                    {
                        (version, report) = (next, to);
                    }
                }
            })
            .unwrap();
        Self {
            code,
            kind,
            shared,
            stop,
            thread: Some(thread),
            _dir: dir,
        }
    }

    pub fn set_fate(&self, fate: Fate) {
        self.shared.lock().unwrap().fate = fate;
    }

    pub fn downloaded(&self) -> Vec<u8> {
        self.shared.lock().unwrap().downloaded.clone()
    }

    /// Like flashing it over USB.
    pub fn set_firmware(&self, firmware: &[u8]) {
        self.shared.lock().unwrap().firmware = firmware.to_vec();
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        self.stop.close();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn comm_data(setup: &Setup) -> BasicCommData {
    BasicCommData {
        password: setup.passcode.to_le_bytes().into(),
        discriminator: setup.discriminator,
    }
}

const NODE: Node<'static> = Node::new(&[Endpoint::new(
    0,
    devices!(DEV_TYPE_ROOT_NODE, DEV_TYPE_OTA_REQUESTOR),
    clusters!(eth; OtaRequestorHandler::CLUSTER),
)]);

fn run(
    setup: &Setup,
    version: u32,
    report: Option<Provider>,
    port: &mut u16,
    shared: &Mutex<Shared>,
    stopped: &async_channel::Receiver<()>,
) -> Result<End, Error> {
    // The same port after a restart, like a real device
    let socket = Udp::bind(*port)?;
    *port = socket.port()?;

    let version_str = version.to_string();
    let info = BasicInfoConfig {
        pid: PRODUCT_ID,
        sw_ver: version,
        sw_ver_str: &version_str,
        product_name: &setup.product_name,
        ..TEST_DEV_DET
    };
    let mut place = Box::<Matter<'_>>::new_uninit();
    let matter: &Matter<'_> = place.init_with(Matter::init(
        &info,
        comm_data(setup).into(),
        &TEST_DEV_ATT,
        *port,
    ));
    let crypto = default_crypto(rand_core::UnwrapErr(getrandom::SysRng), DAC_PRIVKEY);
    let mut place = Box::<MatterBuffers>::new_uninit();
    let buffers: &MatterBuffers = place.init_with(MatterBuffers::init());

    let store = DirKvBlobStore::new(setup.dir.clone());
    matter.startup(matter.kv(store.clone()))?;
    if let Some(identity) = setup.identity.as_ref().filter(|_| !matter.has_fabrics()) {
        join(matter, &crypto, identity)?;
    }
    if !matter.has_fabrics() {
        matter.open_basic_comm_window(900, &crypto, &())?;
    }

    let state = InteractionModelState::<3, 0>::new();
    let providers = Providers::new();
    let ota_state = OtaState::new(0);
    let end = Cell::new(None);
    let restart = async_channel::bounded::<()>(1);
    let mut rand = rand_core::UnwrapErr(getrandom::SysRng);
    let im = InteractionModel::new(
        matter,
        &crypto,
        buffers,
        (
            NODE,
            EthSysHandlerBuilder::new()
                .netif_diag(&SysNetifs)
                .build(matter, rand)
                .chain(
                    |e, c| e == 0 && c == OtaRequestorHandler::CLUSTER.id,
                    Async(
                        OtaRequestorHandler::new(
                            Dataver::new_rand(&mut rand),
                            matter,
                            &providers,
                            &ota_state,
                        )
                        .adapt(),
                    ),
                )
                // Serves nothing: only its `run` matters
                .chain(
                    |_, _| false,
                    Async(Updater {
                        matter,
                        providers: &providers,
                        state: &ota_state,
                        version,
                        report,
                        shared,
                        end: &end,
                        restart: restart.0.clone(),
                    }),
                ),
        ),
        matter.kv(store),
        &state,
    );
    futures_lite::future::block_on(async {
        im.startup().await?;
        let responder = DefaultResponder::new(&im);
        select4(
            matter.run(&crypto, &socket, &socket, NoNetwork),
            select(responder.run::<4, 4>(), im.run()),
            mdns::run(matter, &crypto),
            select(stopped.recv(), restart.1.recv()),
        )
        .await;
        Ok(end.take().unwrap_or(End::Stopped))
    })
}

/// What `own_fabric.h` of the firmware does.
fn join<C: Crypto>(matter: &Matter<'_>, crypto: &C, identity: &[u8]) -> Result<(), Error> {
    let (head, certs) = identity.split_at(1 + 65 + 32 + 16 + 8 + 2);
    assert_eq!(head[0], 1);
    let admin = u64::from_le_bytes(head[114..122].try_into().unwrap());
    let root_len = u16::from_le_bytes(head[122..124].try_into().unwrap());
    let (root, noc) = certs.split_at(root_len.into());
    let key = CanonPkcSecretKeyRef::try_new(&head[66..98])?;
    let ipk = CanonAeadKeyRef::try_new(&head[98..114])?;
    matter.with_state(|state| {
        let fabrics = &mut state.fabrics;
        fabrics.add(crypto, key, root, noc, &[], Some(ipk), 0xFFF1, admin)?;
        Ok(())
    })
}

struct Updater<'a> {
    matter: &'a Matter<'a>,
    providers: &'a Providers,
    state: &'a OtaState,
    version: u32,
    report: Option<Provider>,
    shared: &'a Mutex<Shared>,
    end: &'a Cell<Option<End>>,
    restart: async_channel::Sender<()>,
}

impl Updater<'_> {
    async fn update(&self, ctx: impl HandlerContext) -> Result<(), Error> {
        if let Some(provider) = self.report {
            while let Err(e) = provider
                .notify_applied(self.matter, ctx.crypto(), &[0; 8], self.version)
                .await
            {
                log::warn!("device: could not report: {e}");
                Timer::after(Duration::from_secs(1)).await;
            }
            if self.fate() == Fate::RollBack {
                Timer::after(Duration::from_millis(300)).await;
                self.restart(self.version - 1, None).await;
            }
        }
        loop {
            self.providers.wait_changed().await;
            for provider in self.providers.take_announced() {
                match self.take(&ctx, &provider).await {
                    Ok(Some(version)) => self.restart(version, Some(provider)).await,
                    Ok(None) => log::info!("device: no update"),
                    Err(e) => log::warn!("device: the update failed: {e}"),
                }
            }
        }
    }

    fn runs_base_of(&self, delta: &[u8]) -> bool {
        let id = mf_bundle::firmware_id(&self.shared.lock().unwrap().firmware);
        id.is_ok_and(|id| id == delta[8..40])
    }

    fn fate(&self) -> Fate {
        self.shared.lock().unwrap().fate
    }

    async fn restart(&self, version: u32, report: Option<Provider>) {
        self.end.set(Some(End::Restart { version, report }));
        let _ = self.restart.send(()).await;
        core::future::pending().await
    }

    /// Downloads and checks an update, and returns its version if it is to be started.
    async fn take(
        &self,
        ctx: &impl HandlerContext,
        provider: &Provider,
    ) -> Result<Option<u32>, Error> {
        let (matter, crypto) = (self.matter, ctx.crypto());
        let update = self.state.initiate_update(ctx);
        update.querying();
        let bdx = [DownloadProtocolEnum::BDXSynchronous];
        let offered = provider
            .query(matter, &crypto, &bdx, None, false, |answer| {
                let (Some(version), Some(uri), Some(token)) = (
                    answer.software_version()?,
                    answer.image_uri()?,
                    answer.update_token()?,
                ) else {
                    return Ok(None);
                };
                Ok(Some((version, uri.to_string(), token.0.to_vec())))
            })
            .await?;
        let Some((version, uri, token)) = offered else {
            return Ok(None);
        };

        update.downloading(Some(0));
        let (node, file) = parse_bdx_url(&uri)?;
        let exchange = Exchange::initiate(matter, &crypto, provider.fab_idx, node).await?;
        let mut reader = exchange
            .download(file.as_bytes(), None, OTA_MAX_BLOCK_SIZE)
            .await?;
        let mut buf = [0; 512];
        let header = OtaImageHeader::load(&mut reader, &mut buf).await?;
        let expected = (TEST_DEV_DET.vid, PRODUCT_ID, version);
        if (header.vendor_id, header.product_id, header.software_version) != expected {
            return Err(ErrorCode::InvalidData.into());
        }
        let mut payload = vec![0; header.payload_size as usize];
        let mut len = 0;
        while len < payload.len() {
            // Our firmware sees that in the first block
            if len >= 44 && payload.starts_with(b"MFD1") && !self.runs_base_of(&payload) {
                return Err(ErrorCode::InvalidSignature.into());
            }
            if self.fate() == Fate::Refuse && len > payload.len() / 2 {
                return Err(ErrorCode::InvalidSignature.into());
            }
            len += reader.read(&mut payload[len..]).await?;
        }
        reader.read(&mut [0; 8]).await?;
        if payload.starts_with(b"MFD1") && !self.runs_base_of(&payload) {
            // A delta of one block: CHIP has asked for the permission before our code sees the block
            provider
                .apply_update(matter, &crypto, &token, version)
                .await?;
            return Err(ErrorCode::InvalidSignature.into());
        }

        let mut hash = crypto.hash()?;
        hash.update(&payload)?;
        let mut digest = CryptoSensitive::new();
        hash.finish(&mut digest)?;
        if digest.access().as_slice() != header.image_digest.0 {
            return Err(ErrorCode::InvalidData.into());
        }
        {
            let mut shared = self.shared.lock().unwrap();
            let update = if payload.starts_with(b"MFD1") {
                mf_bundle::apply_delta(&shared.firmware, &payload)
            } else {
                Ok(payload.clone())
            };
            let update = update.and_then(|update| mf_bundle::decode_envelope(&update));
            if let (Ok(update), true) = (update, shared.fate == Fate::Install) {
                shared.firmware = update.firmware;
            }
            shared.downloaded = payload;
        }

        update.applying();
        let answer = provider
            .apply_update(matter, &crypto, &token, version)
            .await?;
        Ok((answer == OtaApplyOutcome::Proceed { delay_secs: 0 }).then_some(version))
    }
}

impl Handler for Updater<'_> {
    fn read(&self, _ctx: impl ReadContext, _reply: impl ReadReply) -> Result<(), Error> {
        Err(ErrorCode::AttributeNotFound.into())
    }

    fn bump_dataver(&self, _ctx: impl MatchContext) {}

    fn run(&self, ctx: impl HandlerContext) -> impl Future<Output = Result<(), Error>> {
        self.update(ctx)
    }
}

impl NonBlockingHandler for Updater<'_> {}
