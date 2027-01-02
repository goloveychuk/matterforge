//! The fabric directory: who we are (`fabric.json`), which devices joined (`nodes.json`) and the lock that keeps a
//! second process away.

use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use anyhow::{bail, Context, Result};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use mf_bundle::FirmwareStore;

use crate::NodeId;

const IDENTITY_FILE: &str = "fabric.json";
const NODES_FILE: &str = "nodes.json";
const LOCK_FILE: &str = "lock";
const FIRMWARE_DIR: &str = "firmware";

/// Our own node is 1.
const FIRST_DEVICE_ID: NodeId = 2;

/// Everything needed to be the same controller again after a restart. Whoever has it controls every device.
#[derive(Serialize, Deserialize)]
pub(crate) struct Identity {
    /// Signs the certificates of the devices (and ours): there is no intermediate CA.
    #[serde(with = "hex")]
    pub ca_key: Vec<u8>,
    #[serde(with = "hex")]
    pub root_cert: Vec<u8>,
    #[serde(with = "hex")]
    pub node_key: Vec<u8>,
    #[serde(with = "hex")]
    pub node_cert: Vec<u8>,
    #[serde(with = "hex")]
    pub ipk: Vec<u8>,
}

/// A device that joined the fabric.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Node {
    pub id: NodeId,
    /// Its product name when it joined, unless the user gave another.
    pub name: String,
    /// Of a board that was flashed here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mac: Option<String>,
    /// Not yet for one that was only flashed: another app has to put it on the network first.
    #[serde(default = "yes")]
    pub joined: bool,
    /// The id of the firmware it got from here last, which is in `firmware/`. It may run another one: then it refuses the
    /// delta.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub firmware: Option<String>,
}

fn yes() -> bool {
    true
}

#[derive(Clone, Serialize, Deserialize)]
struct Nodes {
    /// Never handed out twice: a device that was removed while it was off still has its old id.
    next_id: NodeId,
    nodes: Vec<Node>,
}

pub(crate) struct Store {
    dir: PathBuf,
    nodes: Mutex<Nodes>,
    _lock: File,
}

/// Whether there is a fabric in `dir`, readable or not.
pub(crate) fn exists(dir: &Path) -> bool {
    dir.join(IDENTITY_FILE).exists() || dir.join(NODES_FILE).exists()
}

/// Whether the fabric in `dir` has devices. Also true if its list of them cannot be read.
pub(crate) fn has_devices(dir: &Path) -> bool {
    let nodes = read_json::<Nodes>(&dir.join(NODES_FILE));
    nodes.map_or(true, |nodes| nodes.is_some_and(|n| !n.nodes.is_empty()))
}

impl Store {
    pub fn open(dir: &Path) -> Result<Self> {
        create_private_dir(dir).with_context(|| format!("creating {}", dir.display()))?;
        let path = dir.join(LOCK_FILE);
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&path)
            .with_context(|| format!("opening {}", path.display()))?;
        match lock.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => bail!(
                "another matterforge is using the fabric in {}: wait for it, or stop it",
                dir.display()
            ),
            Err(TryLockError::Error(e)) => {
                return Err(e).with_context(|| format!("locking {}", path.display()))
            }
        }
        let nodes = read_json(&dir.join(NODES_FILE))?.unwrap_or(Nodes {
            next_id: FIRST_DEVICE_ID,
            nodes: Vec::new(),
        });
        Ok(Self {
            dir: dir.to_path_buf(),
            nodes: Mutex::new(nodes),
            _lock: lock,
        })
    }

    /// `None` only for a directory that never had a fabric. A new identity in place of a lost one would leave every
    /// device with a controller that no longer exists.
    pub fn identity(&self) -> Result<Option<Identity>> {
        let path = self.dir.join(IDENTITY_FILE);
        let identity = read_json(&path)?;
        if identity.is_none() && self.dir.join(NODES_FILE).exists() {
            bail!(
                "{} is missing, but {} lists devices that trust it. Restore it from a backup, or delete the directory \
                 to start over with a new fabric (every device then has to be paired again)",
                path.display(),
                self.dir.join(NODES_FILE).display()
            );
        }
        Ok(identity)
    }

    pub fn save_identity(&self, identity: &Identity) -> Result<()> {
        write_json(&self.dir.join(IDENTITY_FILE), identity)
    }

    pub fn nodes(&self) -> Vec<Node> {
        self.lock().nodes.clone()
    }

    pub fn node(&self, id: NodeId) -> Result<Node> {
        let node = self.lock().nodes.iter().find(|n| n.id == id).cloned();
        node.with_context(|| format!("there is no device {id} on this fabric"))
    }

    pub fn reserve_id(&self) -> Result<NodeId> {
        self.update(|nodes| {
            let id = nodes.next_id;
            nodes.next_id += 1;
            id
        })
    }

    /// The id of the board with this MAC address, which has to join (again) after it was flashed.
    pub fn provision(&self, mac: &str, name: &str) -> Result<NodeId> {
        self.update(|nodes| {
            let known = nodes.nodes.iter_mut();
            if let Some(node) = known.into_iter().find(|n| n.mac.as_deref() == Some(mac)) {
                node.name = name.into();
                node.joined = false;
                return node.id;
            }
            let id = nodes.next_id;
            nodes.next_id += 1;
            nodes.nodes.push(Node {
                id,
                name: name.into(),
                mac: Some(mac.into()),
                joined: false,
                firmware: None,
            });
            id
        })
    }

    pub fn set_joined(&self, id: NodeId) -> Result<()> {
        self.update(|nodes| {
            for node in nodes.nodes.iter_mut().filter(|n| n.id == id) {
                node.joined = true;
            }
        })
    }

    /// The firmware a device runs as far as we know.
    pub fn firmware(&self, id: NodeId) -> Option<Vec<u8>> {
        self.firmwares().get(&self.node(id).ok()?.firmware?)
    }

    pub fn set_firmware(&self, id: NodeId, firmware: &[u8]) -> Result<()> {
        let stored = self.firmwares().put(firmware)?;
        self.update(|nodes| {
            if let Some(node) = nodes.nodes.iter_mut().find(|n| n.id == id) {
                node.firmware = Some(stored);
            }
        })?;
        let used = self.nodes().into_iter().filter_map(|n| n.firmware);
        self.firmwares().keep(&used.collect());
        Ok(())
    }

    fn firmwares(&self) -> FirmwareStore {
        FirmwareStore::new(&self.dir.join(FIRMWARE_DIR))
    }

    pub fn add(&self, node: Node) -> Result<()> {
        self.update(|nodes| nodes.nodes.push(node))
    }

    pub fn forget(&self, id: NodeId) -> Result<()> {
        self.update(|nodes| nodes.nodes.retain(|n| n.id != id))
    }

    /// Memory follows the disk, not the other way round.
    fn update<T>(&self, change: impl FnOnce(&mut Nodes) -> T) -> Result<T> {
        let mut current = self.lock();
        let mut next = current.clone();
        let out = change(&mut next);
        write_json(&self.dir.join(NODES_FILE), &next)?;
        *current = next;
        Ok(out)
    }

    fn lock(&self) -> MutexGuard<'_, Nodes> {
        self.nodes.lock().unwrap_or_else(|e| e.into_inner())
    }
}

fn read_json<T: DeserializeOwned>(path: &Path) -> Result<Option<T>> {
    let text = match fs::read(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
    };
    serde_json::from_slice(&text).map(Some).with_context(|| {
        format!(
            "{} is damaged: restore it from a backup (nothing was changed)",
            path.display()
        )
    })
}

/// All or nothing, and readable for the owner only.
fn write_json<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    let tmp = path.with_extension("tmp");
    let write = || -> Result<()> {
        // Left over from a crash, possibly with other permissions
        match fs::remove_file(&tmp) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
            _ => {}
        }
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut file = options.open(&tmp)?;
        file.write_all(&serde_json::to_vec_pretty(value)?)?;
        file.sync_all()?;
        fs::rename(&tmp, path)?;
        Ok(())
    };
    write().with_context(|| format!("writing {}", path.display()))
}

fn create_private_dir(dir: &Path) -> std::io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn identity() -> Identity {
        Identity {
            ca_key: vec![1],
            root_cert: vec![2],
            node_key: vec![3],
            node_cert: vec![4],
            ipk: vec![5],
        }
    }

    #[test]
    fn a_lost_or_damaged_identity_is_never_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(IDENTITY_FILE);
        let store = Store::open(dir.path()).unwrap();
        assert!(store.identity().unwrap().is_none(), "a new directory");

        store.save_identity(&identity()).unwrap();
        store.reserve_id().unwrap();
        assert_eq!(store.identity().unwrap().unwrap().ca_key, [1]);

        fs::write(&path, "{").unwrap();
        assert!(store.identity().is_err(), "damaged");
        fs::remove_file(&path).unwrap();
        assert!(store.identity().is_err(), "lost");
    }

    #[test]
    fn ids_are_not_reused_after_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let id = store.reserve_id().unwrap();
        assert!(!has_devices(dir.path()));
        let node = Node {
            id,
            name: "Lamp".into(),
            mac: None,
            joined: true,
            firmware: None,
        };
        store.add(node.clone()).unwrap();
        assert!(has_devices(dir.path()));
        assert!(Store::open(dir.path()).is_err(), "locked");
        drop(store);

        let store = Store::open(dir.path()).unwrap();
        assert_eq!(store.nodes(), [node]);
        store.forget(id).unwrap();
        assert!(store.node(id).is_err());
        assert_eq!(store.reserve_id().unwrap(), id + 1);
    }

    #[test]
    fn a_board_that_is_flashed_again_stays_the_same_device() {
        let dir = tempfile::tempdir().unwrap();
        // From before boards were told apart
        let old = r#"{"next_id":3,"nodes":[{"id":2,"name":"Old"}]}"#;
        fs::write(dir.path().join(NODES_FILE), old).unwrap();
        let store = Store::open(dir.path()).unwrap();
        assert!(store.node(2).unwrap().joined);

        let id = store.provision("aabbccddeeff", "Lamp").unwrap();
        assert_eq!(id, 3);
        assert!(!store.node(id).unwrap().joined);
        store.set_joined(id).unwrap();
        assert!(store.node(id).unwrap().joined);

        assert_eq!(store.provision("aabbccddeeff", "Desk lamp").unwrap(), id);
        let node = store.node(id).unwrap();
        assert_eq!((&*node.name, node.joined), ("Desk lamp", false));
        assert_eq!(store.provision("aabbccddee00", "Lamp").unwrap(), 4);
    }

    #[cfg(unix)]
    #[test]
    fn keys_are_private() {
        use std::os::unix::fs::PermissionsExt as _;
        let parent = tempfile::tempdir().unwrap();
        let dir = parent.path().join("fabric");
        let store = Store::open(&dir).unwrap();
        store.save_identity(&identity()).unwrap();
        let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&dir), 0o700);
        assert_eq!(mode(&dir.join(IDENTITY_FILE)), 0o600);
    }
}
