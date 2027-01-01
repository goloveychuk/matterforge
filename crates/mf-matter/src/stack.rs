//! The Matter thread. rs-matter's futures cannot move between threads, so everything runs here, and the rest of the
//! program sends [`Request`]s.

use std::sync::mpsc::SyncSender;
use std::time::Duration;

use anyhow::{Context as _, Result};
use async_executor::LocalExecutor;
use rs_matter::bdx::{Bdx, PROTO_ID_BDX};
use rs_matter::clusters;
use rs_matter::crypto::{default_crypto, Crypto};
use rs_matter::dm::clusters::ota_prov::{ClusterAsyncHandler as _, OtaProviderHandler};
use rs_matter::dm::devices::test::{DAC_PRIVKEY, TEST_DEV_ATT, TEST_DEV_COMM, TEST_DEV_DET};
use rs_matter::dm::devices::DEV_TYPE_OTA_PROVIDER;
use rs_matter::dm::{Dataver, EmptyHandler, Endpoint, Node as DmNode};
use rs_matter::im::{InteractionModel, InteractionModelState, PROTO_ID_INTERACTION_MODEL};
use rs_matter::persist::DummyKvBlobStore;
use rs_matter::respond::{ChainedExchangeHandler, Responder};
use rs_matter::sc::SecureChannel;
use rs_matter::transport::network::NoNetwork;
use rs_matter::transport::MatterBuffers;
use rs_matter::utils::futures::{select, select4};
use rs_matter::utils::init::{Init, InitMaybeUninit as _};
use rs_matter::{devices, Matter};

use crate::devices::Ctx;
use crate::provider::{
    DownloadBuffers, Downloads, Provider, Pushes, DOWNLOADS, PROVIDER_CLUSTER, PROVIDER_ENDPOINT,
};
use crate::provision::Provisioned;
use crate::store::{Node, Store};
use crate::udp::Udp;
use crate::window::PairingWindow;
use crate::{identity, mdns, DeviceStatus, NodeId, PairedApp, PushId};

pub(crate) type Reply<T> = SyncSender<Result<T>>;

pub(crate) enum Request {
    Pair {
        code: String,
        name: Option<String>,
        reply: Reply<Node>,
    },
    Status {
        node: NodeId,
        reply: Reply<DeviceStatus>,
    },
    PairedWith {
        node: NodeId,
        reply: Reply<Vec<PairedApp>>,
    },
    OpenPairing {
        node: NodeId,
        minutes: u8,
        reply: Reply<PairingWindow>,
    },
    ClosePairing {
        node: NodeId,
        reply: Reply<()>,
    },
    Provision {
        mac: String,
        name: String,
        reply: Reply<Provisioned>,
    },
    Push {
        node: NodeId,
        payload: Vec<u8>,
        reply: Reply<PushId>,
    },
    Leave {
        node: NodeId,
        reply: Reply<()>,
    },
}

/// Every download keeps one, and the devices report and ask over the others.
const HANDLERS: usize = DOWNLOADS + 4;

const NODE: DmNode<'static> = DmNode::new(&[Endpoint::new(
    PROVIDER_ENDPOINT,
    devices!(DEV_TYPE_OTA_PROVIDER),
    clusters!(OtaProviderHandler::<Provider>::CLUSTER),
)]);

/// Runs until `requests` is closed. An error before `ready` is one of the setup.
pub(crate) fn run(
    store: &Store,
    pushes: &Pushes,
    trial: Duration,
    requests: async_channel::Receiver<Request>,
    ready: impl FnOnce(),
) -> Result<()> {
    let socket = Udp::bind(0).context("opening a UDP socket for Matter")?;
    let port = socket.port()?;

    // It describes a device, which we are not: nothing reads it
    let matter = boxed(Matter::init(
        &TEST_DEV_DET,
        TEST_DEV_COMM,
        &TEST_DEV_ATT,
        port,
    ));
    let matter = &*matter;
    let crypto = default_crypto(rand_core::UnwrapErr(getrandom::SysRng), DAC_PRIVKEY);

    let identity = match store.identity()? {
        Some(identity) => identity,
        None => {
            let identity = identity::create(&crypto).context("creating the fabric")?;
            store.save_identity(&identity)?;
            identity
        }
    };
    let fabric = identity::install(matter, &crypto, &identity)
        .context("the stored fabric is not valid: restore it from a backup")?;
    let ctx = Ctx {
        matter,
        crypto,
        fabric,
        identity,
        store,
    };

    let buffers = boxed(MatterBuffers::<{ 2 * HANDLERS + 1 }>::init());
    let state = InteractionModelState::<1, 0>::new();
    let provider = OtaProviderHandler::new(
        Dataver::new(
            ctx.crypto
                .rand()
                .map(|mut r| rs_matter::crypto::Rng::next_u32(&mut r))?,
        ),
        matter,
        Provider(pushes),
    );
    let im = InteractionModel::new(
        matter,
        &ctx.crypto,
        &*buffers,
        (
            NODE,
            EmptyHandler.chain(
                |endpoint, cluster| endpoint == PROVIDER_ENDPOINT && cluster == PROVIDER_CLUSTER,
                provider.adapt(),
            ),
        ),
        matter.kv(DummyKvBlobStore),
        &state,
    );
    let download_buffers = DownloadBuffers::new();
    let responder = Responder::new(
        "Responder",
        ChainedExchangeHandler::new(
            PROTO_ID_INTERACTION_MODEL,
            &im,
            SecureChannel::new(matter, &ctx.crypto, &im),
        )
        .chain(
            PROTO_ID_BDX,
            Bdx::new(Downloads::new(pushes, &download_buffers)),
        ),
        matter,
        0,
    );
    ready();

    // After everything the tasks borrow
    let tasks = LocalExecutor::new();
    let serve = async {
        while let Ok(request) = requests.recv().await {
            tasks.spawn(answer(&ctx, pushes, trial, request)).detach();
        }
    };
    let transport = async {
        let end = matter.run(&ctx.crypto, &socket, &socket, NoNetwork).await;
        log::error!("the Matter transport stopped: {end:?}");
    };
    let respond = async {
        let end = responder.run::<HANDLERS>().await;
        log::error!("the Matter responder stopped: {end:?}");
    };
    futures_lite::future::block_on(tasks.run(select4(
        select(serve, ctx.watch_provisioned()),
        transport,
        respond,
        mdns::run(matter, &ctx.crypto),
    )));
    Ok(())
}

/// Nobody may be there for the answer any more, which is fine.
async fn answer<C: Crypto>(ctx: &Ctx<'_, C>, pushes: &Pushes, trial: Duration, request: Request) {
    match request {
        Request::Pair { code, name, reply } => {
            let _ = reply.send(ctx.pair(&code, name).await);
        }
        Request::Status { node, reply } => {
            let _ = reply.send(ctx.status(node).await);
        }
        Request::PairedWith { node, reply } => {
            let _ = reply.send(ctx.paired_with(node).await);
        }
        Request::OpenPairing {
            node,
            minutes,
            reply,
        } => {
            let _ = reply.send(ctx.open_pairing(node, minutes).await);
        }
        Request::ClosePairing { node, reply } => {
            let _ = reply.send(ctx.close_pairing(node).await);
        }
        Request::Provision { mac, name, reply } => {
            let _ = reply.send(ctx.provision(&mac, &name));
        }
        Request::Push {
            node,
            payload,
            reply,
        } => {
            let offered = ctx.offer(pushes, node, &payload).await;
            let push = offered.as_ref().ok().copied();
            let _ = reply.send(offered);
            if let Some(push) = push {
                ctx.follow(pushes, push, trial, &payload).await;
            }
        }
        Request::Leave { node, reply } => {
            let _ = reply.send(ctx.leave(node).await);
        }
    }
}

/// Builds a large value where it stays, instead of on the stack.
fn boxed<T>(init: impl Init<T>) -> Box<T> {
    let mut place = Box::<T>::new_uninit();
    place.init_with(init);
    // SAFETY: `init_with` has initialized it, or it would have panicked
    unsafe { place.assume_init() }
}
