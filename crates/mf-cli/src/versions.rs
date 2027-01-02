//! Which project each build came from, and its firmware if a board got it. By the sequence of the build, which the board
//! then reports as its version: that tells what a board of Home Assistant runs, and is the base of its next delta.
//!
//! It is in the cache: without it, updates are sent whole and boards are linked by hand.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use anyhow::{Context, Result};
use mf_bundle::FirmwareStore;
use serde::{Deserialize, Serialize};

const LOG_FILE: &str = "versions.json";
/// Of each project.
const KEEP_BUILDS: usize = 100;
/// Of each project: 1.7 MB each.
const KEEP_FIRMWARES: usize = 10;

#[derive(Serialize, Deserialize)]
struct Made {
    project: String,
    /// Its id in the store.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    firmware: Option<String>,
}

type Log = BTreeMap<u32, Made>;

pub struct Versions {
    dir: PathBuf,
    log: Mutex<Log>,
}

impl Versions {
    pub fn open(dir: &Path) -> Self {
        let log = std::fs::read(dir.join(LOG_FILE)).ok();
        let log = log.and_then(|json| serde_json::from_slice(&json).ok());
        Self {
            dir: dir.to_path_buf(),
            log: Mutex::new(log.unwrap_or_default()),
        }
    }

    pub fn project(&self, version: u32) -> Option<String> {
        self.log().get(&version).map(|made| made.project.clone())
    }

    pub fn firmware(&self, version: u32) -> Option<Vec<u8>> {
        let id = self.log().get(&version)?.firmware.clone()?;
        self.firmwares().get(&id)
    }

    pub fn add(&self, version: u32, project: &str) -> Result<()> {
        let mut log = self.log();
        let made = Made {
            project: project.into(),
            firmware: None,
        };
        log.insert(version, made);
        self.save(&mut log)
    }

    /// A board gets that build.
    pub fn set_firmware(&self, version: u32, project: &str, firmware: &[u8]) -> Result<()> {
        let mut log = self.log();
        let made = Made {
            project: project.into(),
            firmware: Some(self.firmwares().put(firmware)?),
        };
        log.insert(version, made);
        self.save(&mut log)
    }

    /// The project was deleted.
    pub fn forget(&self, project: &str) -> Result<()> {
        let mut log = self.log();
        log.retain(|_, made| made.project != project);
        self.save(&mut log)
    }

    fn save(&self, log: &mut Log) -> Result<()> {
        let mut counts: BTreeMap<String, (usize, usize)> = BTreeMap::new();
        let mut old = Vec::new();
        for (version, made) in log.iter_mut().rev() {
            let (builds, firmwares) = counts.entry(made.project.clone()).or_default();
            *builds += 1;
            *firmwares += usize::from(made.firmware.is_some());
            if *firmwares > KEEP_FIRMWARES {
                made.firmware = None;
            }
            // One with firmware is not as old as it looks: a board runs it
            if *builds > KEEP_BUILDS && made.firmware.is_none() {
                old.push(*version);
            }
        }
        for version in old {
            log.remove(&version);
        }
        std::fs::create_dir_all(&self.dir).with_context(|| self.dir.display().to_string())?;
        crate::projects::replace(&self.dir.join(LOG_FILE), &serde_json::to_string(log)?)?;
        let used: HashSet<String> = log.values().filter_map(|m| m.firmware.clone()).collect();
        self.firmwares().keep(&used);
        Ok(())
    }

    fn firmwares(&self) -> FirmwareStore {
        FirmwareStore::new(&self.dir)
    }

    fn log(&self) -> MutexGuard<'_, Log> {
        self.log.lock().unwrap_or_else(|e| e.into_inner())
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// What the store takes for a `firmware.bin` that can be updated with a delta.
    pub fn firmware(fill: u8) -> Vec<u8> {
        let mut image = vec![fill; 4096];
        (image[0], image[23]) = (0xE9, 1);
        image[100..110].copy_from_slice(b"mf-delta-1");
        let id = <sha2::Sha256 as sha2::Digest>::digest(&image);
        image.extend(id);
        image
    }

    #[test]
    fn only_old_firmware_is_dropped_and_a_restart_changes_nothing() {
        let dir = std::env::temp_dir().join(format!("mf-versions-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let versions = Versions::open(&dir);
        for version in 1..=KEEP_FIRMWARES as u32 + 1 {
            let image = firmware(version as u8);
            versions.set_firmware(version, "lamp", &image).unwrap();
        }
        versions.set_firmware(99, "fan", &firmware(99)).unwrap();
        versions.add(100, "lamp").unwrap();

        let versions = Versions::open(&dir);
        assert!(versions.firmware(1).is_none());
        assert_eq!(versions.project(1).as_deref(), Some("lamp"));
        assert_eq!(versions.firmware(2), Some(firmware(2)));
        assert!(versions.firmware(100).is_none(), "no board has it");

        versions.forget("lamp").unwrap();
        assert_eq!(versions.project(2), None);
        assert_eq!(versions.firmware(99), Some(firmware(99)));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
