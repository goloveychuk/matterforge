//! Device projects for the web IDE: every folder with a `device.ts` in one directory, laid out like `matterforge init`
//! does, so the CLI and any editor work on the same files.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{bail, ensure, Context, Result};
use mf_bundle::SigningKey;
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tiny_http::Method;

use crate::project::{self, Project, KEY_FILE, SEQ_FILE, STATE_DIR};
use crate::versions::Versions;

const SOURCE: &str = "device.ts";
const TARGET_FILE: &str = "target";
/// Which project the firmware of a board was built from.
const NODES_FILE: &str = ".devices.json";
/// Removed projects: they have the signing key, without which their devices take no more updates.
const TRASH: &str = ".trash";

pub struct BuildInputs {
    pub device: PathBuf,
    /// From before device.ts could say so: its `thread` means `thread-mtd`.
    pub battery: bool,
    pub key: SigningKey,
    pub sequence: u32,
    pub passcode: u32,
    pub discriminator: u16,
}

/// A board as Home Assistant knows it.
#[derive(Deserialize)]
pub struct HomeAssistantBoard {
    id: String,
    version: Option<u32>,
    /// The same board on our own fabric.
    twin: Option<u64>,
}

pub struct Projects {
    dir: PathBuf,
    pub versions: Versions,
    /// Requests run on their own threads.
    lock: Mutex<()>,
}

impl Projects {
    pub fn open(dir: &Path, cache: &Path) -> Result<Self> {
        std::fs::create_dir_all(dir).with_context(|| dir.display().to_string())?;
        Ok(Self {
            dir: dir.to_path_buf(),
            versions: Versions::open(&cache.join("firmware")),
            lock: Mutex::new(()),
        })
    }

    /// `parts` is what follows `/api/projects/`.
    pub fn route(&self, method: &Method, parts: &[&str], body: &[u8]) -> Option<Result<Value>> {
        let _guard = self.guard();
        Some(match (method, parts) {
            (Method::Get, []) => self.list(),
            (Method::Post, []) => self.create(body),
            (Method::Get, [name]) => self.read(name),
            (Method::Put, [name]) => self.write(name, body),
            (Method::Delete, [name]) => self.remove(name),
            (Method::Get, [name, "key"]) => self.key(name, false),
            (Method::Get, [name, "key", "backup"]) => self.key(name, true),
            (Method::Put, [name, "key"]) => self.set_key(name, body),
            (Method::Post, [name, "key"]) => self.new_key(name),
            (Method::Put, [name, "nodes", node]) => self.link_locked(name, node),
            _ => return None,
        })
    }

    /// What a build of this project is made from. Takes a new sequence.
    pub fn build_inputs(&self, name: &str) -> Result<BuildInputs> {
        let _guard = self.guard();
        let dir = self.find(name)?;
        let project = Project::new(&dir);
        let key = self.signing_key(&project)?;
        let (passcode, discriminator) = project.pairing_credentials()?;
        Ok(BuildInputs {
            device: dir.join(SOURCE),
            battery: self
                .target(name)
                .is_some_and(|target| target.contains("-thread-mtd")),
            key,
            sequence: project.next_bundle_seq()?.try_into()?,
            passcode,
            discriminator,
        })
    }

    /// A board that runs this project: the number of a device of our fabric, or the id of one of Home Assistant.
    pub fn link(&self, name: &str, node: &str) -> Result<Value> {
        let _guard = self.guard();
        self.link_locked(name, node)
    }

    /// For a device that left the fabric.
    pub fn unlink(&self, node: &str) -> Result<()> {
        let _guard = self.guard();
        let mut nodes = self.nodes()?;
        if nodes.remove(node).is_some() {
            self.save_nodes(&nodes)?;
        }
        Ok(())
    }

    /// The project of every board that has one.
    pub fn links(&self) -> Result<BTreeMap<String, String>> {
        let _guard = self.guard();
        self.nodes()
    }

    /// [`Self::links`] with these boards, as far as they can be told: a board reports the sequence of its build.
    pub fn link_boards(&self, boards: &[HomeAssistantBoard]) -> Result<BTreeMap<String, String>> {
        let _guard = self.guard();
        let mut nodes = self.nodes()?;
        let before = nodes.clone();
        for board in boards.iter().filter(|board| is_board(&board.id)) {
            let built = board.version.and_then(|v| self.versions.project(v));
            let built = built.filter(|project| self.find(project).is_ok());
            let twin = || nodes.get(&board.twin?.to_string()).cloned();
            let linked = || nodes.get(&board.id).cloned();
            if let Some(project) = built.or_else(linked).or_else(twin) {
                nodes.insert(board.id.clone(), project);
            }
        }
        if nodes != before {
            self.save_nodes(&nodes)?;
        }
        Ok(nodes)
    }

    fn guard(&self) -> MutexGuard<'_, ()> {
        self.lock.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn list(&self) -> Result<Value> {
        let mut projects = Vec::new();
        for entry in std::fs::read_dir(&self.dir)? {
            let name = entry?.file_name().to_string_lossy().into_owned();
            let source = self.dir.join(&name).join(SOURCE);
            let Ok(meta) = source.metadata() else {
                continue;
            };
            if !is_name(&name) {
                continue;
            }
            let modified = meta.modified()?.duration_since(UNIX_EPOCH)?.as_millis();
            projects.push(json!({
                "name": name,
                "modified": modified as u64,
                "source": std::fs::read_to_string(&source).unwrap_or_default(),
            }));
        }
        projects.sort_by_key(|p| p["name"].as_str().unwrap_or_default().to_lowercase());
        Ok(projects.into())
    }

    fn create(&self, body: &[u8]) -> Result<Value> {
        let body: Value = serde_json::from_slice(body).context("expected JSON")?;
        let name = text(&body, "name")?;
        ensure!(
            is_name(name),
            "a name has letters, digits, `-`, `_` and `.` only"
        );
        let dir = self.dir.join(name);
        ensure!(!dir.exists(), "there is a folder \"{name}\" already");
        std::fs::create_dir_all(dir.join(STATE_DIR))?;
        std::fs::write(dir.join(".gitignore"), format!("{STATE_DIR}/\n"))?;
        replace(&dir.join(SOURCE), text(&body, "source")?)?;
        self.read(name)
    }

    fn read(&self, name: &str) -> Result<Value> {
        let path = self.find(name)?.join(SOURCE);
        let source = std::fs::read_to_string(&path).with_context(|| path.display().to_string())?;
        Ok(json!({
            "name": name,
            "source": source,
            "revision": revision(&source),
            "target": self.target(name),
        }))
    }

    /// Saves the source, unless it is no longer the one that the page edited: then that one is returned as `conflict`.
    fn write(&self, name: &str, body: &[u8]) -> Result<Value> {
        let body: Value = serde_json::from_slice(body).context("expected JSON")?;
        let source = text(&body, "source")?;
        let current = self.read(name)?;
        if current["revision"] != body["revision"] && current["source"] != body["source"] {
            return Ok(json!({ "conflict": current }));
        }
        let dir = self.find(name)?;
        replace(&dir.join(SOURCE), source)?;
        match std::fs::remove_file(dir.join(STATE_DIR).join(TARGET_FILE)) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
        Ok(json!({ "revision": revision(source) }))
    }

    fn remove(&self, name: &str) -> Result<Value> {
        let dir = self.find(name)?;
        let trash = self.dir.join(TRASH);
        std::fs::create_dir_all(&trash)?;
        let to = trash.join(format!("{name}-{}", now()));
        std::fs::rename(&dir, &to).with_context(|| to.display().to_string())?;
        let mut nodes = self.nodes()?;
        nodes.retain(|_, project| project != name);
        self.save_nodes(&nodes)?;
        self.versions.forget(name)?;
        Ok(json!({}))
    }

    /// Makes one if there is none.
    fn signing_key(&self, project: &Project) -> Result<SigningKey> {
        let path = project.state_dir().join(KEY_FILE);
        if path.is_file() {
            project.signing_key(None)
        } else {
            project::write_new_key(&path)
        }
    }

    /// With the `secret`, it is the backup that the web IDE exports.
    fn key(&self, name: &str, secret: bool) -> Result<Value> {
        let dir = self.find(name)?;
        let project = Project::new(&dir);
        let path = project.state_dir().join(KEY_FILE);
        let key = self.signing_key(&project)?;
        let (passcode, discriminator) = project.pairing_credentials()?;
        let sequence = std::fs::read_to_string(project.state_dir().join(SEQ_FILE));
        let sequence = sequence.ok().and_then(|s| s.trim().parse::<u64>().ok());
        let created = path.metadata()?.modified()?.duration_since(UNIX_EPOCH)?;
        let mut json = json!({
            "format": "matterforge-signing-key",
            "version": 1,
            "project": name,
            "created_at": created.as_millis() as u64,
            "public_key_hex": mf_bundle::verifying_key_hex(&key.verifying_key()),
            "last_bundle_seq": sequence.unwrap_or(0),
            "passcode": passcode,
            "discriminator": discriminator,
        });
        if secret {
            json["signing_key_hex"] = json!(mf_bundle::signing_key_to_hex(&key));
        }
        Ok(json)
    }

    fn new_key(&self, name: &str) -> Result<Value> {
        let path = self.find(name)?.join(STATE_DIR).join(KEY_FILE);
        self.keep_old_key(&path)?;
        project::write_new_key(&path)?;
        self.key(name, false)
    }

    /// Takes what there is of the key, pairing code and sequence in a backup.
    fn set_key(&self, name: &str, body: &[u8]) -> Result<Value> {
        let body: Value = serde_json::from_slice(body).context("expected JSON")?;
        let dir = self.find(name)?;
        let project = Project::new(&dir);
        if let Some(seed) = body["signing_key_hex"].as_str() {
            let key = mf_bundle::parse_signing_key(seed).context("not a signing key")?;
            let public_key = mf_bundle::verifying_key_hex(&key.verifying_key());
            let expected = body["public_key_hex"].as_str();
            ensure!(
                expected.is_none_or(|e| e.eq_ignore_ascii_case(&public_key)),
                "the backup is damaged: its two halves do not belong together"
            );
            let path = project.state_dir().join(KEY_FILE);
            if project.signing_key(None).ok().map(|k| k.to_bytes()) != Some(key.to_bytes()) {
                self.keep_old_key(&path)?;
                project::write_key(&path, &key)?;
            }
        }
        if let (Some(passcode), Some(discriminator)) =
            (body["passcode"].as_u64(), body["discriminator"].as_u64())
        {
            project.set_pairing_credentials(passcode.try_into()?, discriminator.try_into()?)?;
        }
        let sequence = body["last_bundle_seq"].as_u64().unwrap_or(0);
        if sequence
            > self.key(name, false)?["last_bundle_seq"]
                .as_u64()
                .unwrap_or(0)
        {
            replace(
                &project.state_dir().join(SEQ_FILE),
                &format!("{sequence}\n"),
            )?;
        }
        self.key(name, false)
    }

    fn keep_old_key(&self, path: &Path) -> Result<()> {
        if path.exists() {
            std::fs::rename(path, path.with_extension(format!("key.{}", now())))?;
        }
        Ok(())
    }

    /// Older versions kept the target here, and only there told Thread devices on batteries from others. The page carries
    /// that over into device.ts, and the next save removes the file.
    fn target(&self, name: &str) -> Option<String> {
        let path = self.dir.join(name).join(STATE_DIR).join(TARGET_FILE);
        let target = std::fs::read_to_string(path).ok()?;
        Some(target.trim().to_string())
    }

    fn link_locked(&self, name: &str, node: &str) -> Result<Value> {
        self.find(name)?;
        ensure!(is_board(node), "there is no board \"{node}\"");
        let mut nodes = self.nodes()?;
        nodes.insert(node.to_string(), name.to_string());
        self.save_nodes(&nodes)?;
        Ok(json!({}))
    }

    fn nodes(&self) -> Result<BTreeMap<String, String>> {
        let path = self.dir.join(NODES_FILE);
        match std::fs::read(&path) {
            Ok(json) => serde_json::from_slice(&json).with_context(|| path.display().to_string()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(BTreeMap::new()),
            Err(e) => Err(e).with_context(|| path.display().to_string()),
        }
    }

    fn save_nodes(&self, nodes: &BTreeMap<String, String>) -> Result<()> {
        replace(
            &self.dir.join(NODES_FILE),
            &serde_json::to_string_pretty(nodes)?,
        )
    }

    fn find(&self, name: &str) -> Result<PathBuf> {
        let dir = self.dir.join(name);
        if !is_name(name) || !dir.join(SOURCE).is_file() {
            bail!("there is no device \"{name}\"");
        }
        Ok(dir)
    }
}

/// Names are in URLs and paths. Those with a dot in front are ours.
fn is_name(name: &str) -> bool {
    let allowed = |b: u8| b.is_ascii_alphanumeric() || b"-_.".contains(&b);
    !name.is_empty() && name.len() <= 64 && !name.starts_with('.') && name.bytes().all(allowed)
}

/// A number, or what custom_components/matterforge/boards.py makes.
fn is_board(id: &str) -> bool {
    let allowed = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-';
    (1..=64).contains(&id.len()) && id.bytes().all(allowed)
}

fn text<'a>(body: &'a Value, field: &str) -> Result<&'a str> {
    body[field]
        .as_str()
        .with_context(|| format!("`{field}` is missing"))
}

fn revision(source: &str) -> String {
    hex::encode(&Sha256::digest(source)[..8])
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |t| t.as_secs())
}

/// Never leaves half a file.
pub fn replace(path: &Path, content: &str) -> Result<()> {
    let mut temporary = path.as_os_str().to_owned();
    temporary.push(".new");
    let write = || {
        std::fs::write(&temporary, content)?;
        std::fs::rename(&temporary, path)
    };
    write().with_context(|| path.display().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Scratch(Projects);

    impl Scratch {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("mf-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            Self(Projects::open(&dir, &dir.join(".cache")).unwrap())
        }

        fn call(&self, method: Method, path: &str, body: Value) -> Result<Value> {
            let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
            self.0
                .route(&method, &parts, body.to_string().as_bytes())
                .expect("a route")
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0.dir);
        }
    }

    #[test]
    fn an_edit_never_overwrites_one_from_elsewhere() {
        let s = Scratch::new("edit");
        let made = json!({ "name": "lamp", "source": "1" });
        let first = s.call(Method::Post, "", made.clone()).unwrap();
        assert!(s.call(Method::Post, "", made).is_err(), "exists");

        let edit = json!({ "source": "2", "revision": first["revision"] });
        let second = s.call(Method::Put, "lamp", edit.clone()).unwrap();
        assert!(second["revision"].is_string());
        // The answer was lost, and the page sends it again
        assert_eq!(s.call(Method::Put, "lamp", edit).unwrap(), second);

        std::fs::write(s.0.dir.join("lamp/device.ts"), "from an editor").unwrap();
        let late = json!({ "source": "3", "revision": second["revision"] });
        let answer = s.call(Method::Put, "lamp", late).unwrap();
        assert_eq!(answer["conflict"]["source"], "from an editor");
        let now = s.call(Method::Get, "lamp", Value::Null).unwrap();
        assert_eq!(now["source"], "from an editor");
        assert_eq!(now["target"], Value::Null);
    }

    #[test]
    fn legacy_targets_are_read_once_and_removed_on_save() {
        let s = Scratch::new("legacy-target");
        let made = json!({ "name": "lamp", "source": "1", "target": "esp32c6-thread-mtd" });
        let first = s.call(Method::Post, "", made).unwrap();
        assert_eq!(first["target"], Value::Null);
        let target = s.0.dir.join("lamp").join(STATE_DIR).join(TARGET_FILE);
        assert!(!target.exists());
        std::fs::write(&target, "esp32c6-thread-mtd\n").unwrap();
        let legacy = s.call(Method::Get, "lamp", Value::Null).unwrap();
        assert_eq!(legacy["target"], "esp32c6-thread-mtd");
        let list = s.call(Method::Get, "", Value::Null).unwrap();
        assert_eq!(list[0]["source"], "1");
        assert!(list[0].get("target").is_none());
        assert!(s
            .0
            .route(&Method::Put, &["lamp", "target"], b"{}")
            .is_none());

        let conflict = json!({ "source": "2", "revision": "stale" });
        assert!(s
            .call(Method::Put, "lamp", conflict)
            .unwrap()
            .get("conflict")
            .is_some());
        assert!(target.exists());
        let edit = json!({ "source": "2", "revision": legacy["revision"] });
        s.call(Method::Put, "lamp", edit).unwrap();
        assert!(!target.exists());
        assert_eq!(
            s.call(Method::Get, "lamp", Value::Null).unwrap()["target"],
            Value::Null
        );
    }

    #[test]
    fn list_keeps_projects_with_non_utf8_source() {
        let s = Scratch::new("non-utf8");
        s.call(Method::Post, "", json!({ "name": "lamp", "source": "" }))
            .unwrap();
        std::fs::write(s.0.dir.join("lamp/device.ts"), [0xff]).unwrap();
        let list = s.call(Method::Get, "", Value::Null).unwrap();
        assert_eq!(list.as_array().unwrap().len(), 1);
        assert_eq!(list[0]["name"], "lamp");
        assert_eq!(list[0]["source"], "");
    }

    #[test]
    fn nothing_outside_of_the_directory_can_be_named() {
        let s = Scratch::new("names");
        for name in ["..", ".trash", "a b", "", "ä"] {
            let body = json!({ "name": name, "source": "" });
            assert!(s.call(Method::Post, "", body).is_err(), "{name}");
        }
        let parts = ["../mf"];
        assert!(s.0.route(&Method::Get, &parts, b"").unwrap().is_err());
    }

    #[test]
    fn boards_of_home_assistant_are_linked_by_what_they_run() {
        let s = Scratch::new("boards");
        for name in ["lamp", "fan", "gone"] {
            let made = json!({ "name": name, "source": "" });
            s.call(Method::Post, "", made).unwrap();
        }
        let link = |version: u32, twin: Option<u64>| {
            let board = HomeAssistantBoard {
                id: "ha-1-5".into(),
                version: Some(version),
                twin,
            };
            let links = s.0.link_boards(&[board]).unwrap();
            links.get("ha-1-5").cloned()
        };
        assert_eq!(link(1, None), None);

        // From before, by hand on our own fabric
        s.call(Method::Put, "fan/nodes/7", Value::Null).unwrap();
        assert_eq!(link(1, Some(7)).as_deref(), Some("fan"));
        // By hand
        s.call(Method::Put, "lamp/nodes/ha-1-5", Value::Null)
            .unwrap();
        assert_eq!(link(1, Some(7)).as_deref(), Some("lamp"));
        // Flashed with another one
        s.0.versions.add(100, "fan").unwrap();
        assert_eq!(link(100, None).as_deref(), Some("fan"));
        assert_eq!(link(101, None).as_deref(), Some("fan"), "stays");

        s.0.versions.add(102, "gone").unwrap();
        std::fs::remove_dir_all(s.0.dir.join("gone")).unwrap();
        assert_eq!(link(102, None).as_deref(), Some("fan"));
        assert!(s
            .call(Method::Put, "lamp/nodes/HA%2F..", Value::Null)
            .is_err());
    }

    #[test]
    fn keys_survive_replacement_and_removal() {
        let s = Scratch::new("keys");
        let made = json!({ "name": "lamp", "source": "" });
        s.call(Method::Post, "", made).unwrap();
        let first = s.call(Method::Get, "lamp/key/backup", Value::Null).unwrap();
        assert_eq!(
            s.call(Method::Get, "lamp/key/backup", Value::Null).unwrap(),
            first,
            "stays"
        );

        let second = s.call(Method::Post, "lamp/key", Value::Null).unwrap();
        assert_ne!(first["signing_key_hex"], second["signing_key_hex"]);
        let mut backup = first.clone();
        backup["last_bundle_seq"] = json!(4_000_000_000u64);
        let restored = s.call(Method::Put, "lamp/key", backup.clone()).unwrap();
        assert_eq!(restored["public_key_hex"], first["public_key_hex"]);
        assert_eq!(restored["passcode"], first["passcode"]);
        let shown = s.call(Method::Get, "lamp/key", Value::Null).unwrap();
        assert!(shown["signing_key_hex"].is_null(), "only in a backup");
        let inputs = s.0.build_inputs("lamp").unwrap();
        assert_eq!(inputs.sequence, 4_000_000_001);
        assert_eq!(
            mf_bundle::signing_key_to_hex(&inputs.key),
            first["signing_key_hex"]
        );
        backup["public_key_hex"] = second["public_key_hex"].clone();
        assert!(s.call(Method::Put, "lamp/key", backup.clone()).is_err());

        s.call(Method::Put, "lamp/nodes/7", Value::Null).unwrap();
        assert_eq!(s.0.links().unwrap()["7"], "lamp");
        s.0.versions.add(9, "lamp").unwrap();
        s.call(Method::Delete, "lamp", Value::Null).unwrap();
        assert_eq!(s.call(Method::Get, "", Value::Null).unwrap(), json!([]));
        assert!(s.0.links().unwrap().is_empty());
        assert_eq!(s.0.versions.project(9), None);
        let trash = std::fs::read_dir(s.0.dir.join(TRASH)).unwrap();
        let kept = trash.last().unwrap().unwrap().path();
        assert!(kept.join(".matterforge/signing.key").is_file());
    }
}
