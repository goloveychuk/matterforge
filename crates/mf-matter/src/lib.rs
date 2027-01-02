//! MatterForge's own Matter fabric. A device that is in Home Assistant or Apple Home already joins this one too, over the
//! network, and then takes updates from us and opens pairing windows for other apps. Its other fabrics are not touched.
//!
//! [`Fabric`] is the controller: it owns the fabric directory and a thread with the Matter stack (rs-matter). Its methods
//! block, for seconds if the device is far away on Thread, and may be called from several threads.

mod devices;
mod identity;
mod mdns;
mod provider;
mod provision;
mod push;
mod stack;
mod store;
mod udp;
mod window;

use std::path::Path;
use std::sync::mpsc::sync_channel;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

use anyhow::{anyhow, Context, Result};

use provider::Pushes;
use stack::{Reply, Request};
use store::Store;

pub use provision::Provisioned;
pub use store::Node;
pub use window::{render_qr, setup_code, PairingWindow, SetupCode};

pub type NodeId = u64;
pub type PushId = u64;

/// The firmware keeps new logic and firmware on trial for 30 s (`CONFIG_MF_LOGIC_HEALTH_GATE_MS`), counted from its
/// start, and goes back if they fail.
const TRIAL: Duration = Duration::from_secs(40);

/// What a device says about itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceStatus {
    pub product_name: String,
    pub vendor_id: u16,
    pub product_id: u16,
    /// The sequence of its last update.
    pub version: u32,
    /// It is downloading or installing an update, from anyone.
    pub updating: bool,
}

/// An app a device is paired with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairedApp {
    pub vendor_id: u16,
    /// The name the app gave its fabric, often empty.
    pub label: String,
    pub ours: bool,
}

impl PairedApp {
    pub fn vendor(&self) -> Option<&'static str> {
        Some(match self.vendor_id {
            _ if self.ours => "MatterForge",
            0x1349 => "Apple Home",
            0x1384 => "Apple Keychain",
            0x134B => "Home Assistant",
            0x6006 => "Google Home",
            0x1217 => "Amazon Alexa",
            0x10E1 => "SmartThings",
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PushState {
    /// It was told about the update, and will ask for it.
    WaitingForDevice,
    Downloading {
        percent: u8,
    },
    /// It has the whole image, and checks, installs and starts it.
    Installing,
    /// The new version runs on trial: the device still goes back if it fails.
    Checking,
    Done,
    /// The device refused the downloaded image, or the new version failed its trial.
    RolledBack {
        running: u32,
    },
    Failed(String),
}

impl PushState {
    pub fn is_final(&self) -> bool {
        matches!(self, Self::Done | Self::RolledBack { .. } | Self::Failed(_))
    }
}

/// The controller of one fabric. Stops when dropped, along with the pushes that are still under way.
pub struct Fabric {
    store: Arc<Store>,
    pushes: Arc<Pushes>,
    requests: async_channel::Sender<Request>,
    thread: Option<JoinHandle<()>>,
}

impl Fabric {
    /// Whether there is a fabric in `dir`.
    pub fn exists(dir: &Path) -> bool {
        store::exists(dir)
    }

    /// Whether there is a fabric with devices in `dir`.
    pub fn has_devices(dir: &Path) -> bool {
        store::has_devices(dir)
    }

    /// Opens the fabric in `dir`, or creates one if there is none.
    pub fn open(dir: &Path) -> Result<Self> {
        Self::open_with(dir, TRIAL)
    }

    /// [`Self::open`], for devices that keep an update on trial for another time than ours do.
    pub fn open_with(dir: &Path, trial: Duration) -> Result<Self> {
        let store = Arc::new(Store::open(dir)?);
        let pushes = Arc::new(Pushes::default());
        let (requests, inbox) = async_channel::unbounded();
        let (ready, started) = sync_channel(1);
        let thread = std::thread::Builder::new()
            .name("matter".into())
            // Without optimization, the state machines of rs-matter do not fit the default of 2 MB
            .stack_size(16 << 20)
            .spawn({
                let (store, pushes) = (store.clone(), pushes.clone());
                move || {
                    let end = stack::run(&store, &pushes, trial, inbox, || {
                        let _ = ready.send(Ok(()));
                    });
                    if let Err(e) = end {
                        let _ = ready.send(Err(e));
                    }
                }
            })?;
        let fabric = Self {
            store,
            pushes,
            requests,
            thread: Some(thread),
        };
        started
            .recv()
            .context("the Matter thread stopped")?
            .map(|()| fabric)
    }

    /// Tells this fabric from others in what a device says of its fabrics: they can have the same number and vendor.
    pub fn root_public_key(&self) -> Result<Vec<u8>> {
        let identity = self.store.identity()?.context("there is no fabric")?;
        Ok(identity::public_key(&identity.root_cert)?)
    }

    /// The devices that joined or are to join, reachable or not.
    pub fn nodes(&self) -> Vec<Node> {
        self.store.nodes()
    }

    /// Adds a device, with the code its app shows for sharing it: 11 digits or the text of a QR code (`MT:…`). It has to
    /// be on the network already, so it is paired with Home Assistant or Apple Home first.
    pub fn pair(&self, code: &str, name: Option<&str>) -> Result<Node> {
        let (code, name) = (code.to_string(), name.map(str::to_string));
        self.ask(|reply| Request::Pair { code, name, reply })
    }

    /// Makes the board with this MAC address a device of the fabric. With the returned identity in its factory data, it joins
    /// by itself once Home Assistant or Apple Home has put it on the network; until then [`Node::joined`] is false.
    pub fn provision(&self, mac: &str, name: &str) -> Result<Provisioned> {
        let (mac, name) = (mac.to_string(), name.to_string());
        self.ask(|reply| Request::Provision { mac, name, reply })
    }

    pub fn status(&self, node: NodeId) -> Result<DeviceStatus> {
        self.ask_device(node, |reply| Request::Status { node, reply })
    }

    pub fn paired_with(&self, node: NodeId) -> Result<Vec<PairedApp>> {
        self.ask_device(node, |reply| Request::PairedWith { node, reply })
    }

    /// Lets another app pair with the device for `minutes` (3 to 15), over the network.
    pub fn open_pairing(&self, node: NodeId, minutes: u8) -> Result<PairingWindow> {
        self.ask_device(node, |reply| Request::OpenPairing {
            node,
            minutes,
            reply,
        })
    }

    /// Closes the pairing window, whoever opened it.
    pub fn close_pairing(&self, node: NodeId) -> Result<()> {
        self.ask_device(node, |reply| Request::ClosePairing { node, reply })
    }

    /// Starts an update with a signed `MFOT` or `MFFW`; [`Self::push_state`] tells how it goes. It goes out as a delta if we
    /// have the firmware of the device, and again as a whole if the device does not take that.
    pub fn push(&self, node: NodeId, payload: Vec<u8>) -> Result<PushId> {
        self.ask_device(node, |reply| Request::Push {
            node,
            payload,
            reply,
        })
    }

    pub fn push_state(&self, push: PushId) -> Result<PushState> {
        if self.requests.is_closed() {
            return Err(stopped());
        }
        self.pushes
            .state(push)
            .with_context(|| format!("there is no push {push}"))
    }

    /// The bytes that are sent, and those of the whole update. They change if the device does not take a delta.
    pub fn push_size(&self, push: PushId) -> Result<(usize, usize)> {
        self.pushes
            .size_of(push)
            .with_context(|| format!("there is no push {push}"))
    }

    /// Tells us the `firmware.bin` of a device that got it in another way, like over USB.
    pub fn set_firmware(&self, node: NodeId, firmware: &[u8]) -> Result<()> {
        self.store.node(node)?;
        self.store.set_firmware(node, firmware)
    }

    /// Takes a device off this fabric. It stays paired with its other apps.
    pub fn remove(&self, node: NodeId) -> Result<()> {
        self.ask_device(node, |reply| Request::Leave { node, reply })?;
        self.store.forget(node)
    }

    /// [`Self::remove`] for a device that no longer exists. If it does, it still has this fabric.
    pub fn forget(&self, node: NodeId) -> Result<()> {
        self.store.node(node)?;
        self.store.forget(node)
    }

    fn ask_device<T>(&self, node: NodeId, request: impl FnOnce(Reply<T>) -> Request) -> Result<T> {
        self.store.node(node)?;
        self.ask(request)
    }

    fn ask<T>(&self, request: impl FnOnce(Reply<T>) -> Request) -> Result<T> {
        let (reply, answer) = sync_channel(1);
        self.requests
            .send_blocking(request(reply))
            .map_err(|_| stopped())?;
        answer.recv().map_err(|_| stopped())?
    }
}

impl Drop for Fabric {
    fn drop(&mut self) {
        self.requests.close();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn stopped() -> anyhow::Error {
    anyhow!("the Matter thread stopped")
}
