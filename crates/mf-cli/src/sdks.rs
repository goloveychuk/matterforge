//! The firmware SDKs that the server links with. A release is pinned to its own: a list next to it has their SHA-256, and
//! where to get them.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{bail, ensure, Context, Result};
use flate2::read::GzDecoder;
use mf_linker::SDK_MANIFEST_FILE;
use serde::Deserialize;
use sha2::{Digest, Sha256};

/// One archive of scripts/package-web-sdk.sh.
#[derive(Deserialize)]
struct Pin {
    sha256: String,
    bytes: u64,
    /// `https://…`, or a file next to the list.
    from: String,
}

pub struct Sdks {
    /// By target. Without a list: what is installed on this computer.
    pins: Option<BTreeMap<String, Pin>>,
    beside: PathBuf,
    cache: PathBuf,
}

impl Sdks {
    pub fn open(list: Option<&Path>, cache: &Path) -> Result<Self> {
        let pins = list
            .map(|list| {
                let json = std::fs::read(list).with_context(|| list.display().to_string())?;
                serde_json::from_slice(&json).with_context(|| list.display().to_string())
            })
            .transpose()?;
        Ok(Self {
            pins,
            beside: list.and_then(Path::parent).unwrap_or(Path::new("")).into(),
            cache: cache.join("sdks"),
        })
    }

    /// The directory of an SDK. `progress` gets the bytes that are there, and all.
    pub fn get(&self, target: &str, progress: &dyn Fn(u64, u64)) -> Result<PathBuf> {
        let Some(pins) = &self.pins else {
            return installed(target);
        };
        let pin = pins
            .get(target)
            .with_context(|| format!("this version comes without the SDK {target}"))?;
        let dir = self.cache.join(&pin.sha256);
        if !dir.join(SDK_MANIFEST_FILE).is_file() {
            let archive = self.fetch(pin, progress)?;
            self.unpack(&archive, target, &dir)?;
            self.remove_others(pins);
        }
        Ok(dir)
    }

    fn fetch(&self, pin: &Pin, progress: &dyn Fn(u64, u64)) -> Result<Vec<u8>> {
        let from = &pin.from;
        let mut reader: Box<dyn Read> = if from.contains("://") {
            let agent: ureq::Agent = ureq::Agent::config_builder()
                .timeout_connect(Some(Duration::from_secs(30)))
                .timeout_global(Some(Duration::from_secs(900)))
                .build()
                .into();
            let response = agent
                .get(from)
                .call()
                .with_context(|| format!("cannot download {from}"))?;
            Box::new(response.into_body().into_reader())
        } else {
            let path = self.beside.join(from);
            Box::new(std::fs::File::open(&path).with_context(|| path.display().to_string())?)
        };
        let mut data = Vec::new();
        let mut chunk = vec![0; 1 << 16];
        loop {
            let n = reader
                .read(&mut chunk)
                .with_context(|| format!("cannot download {from}"))?;
            if n == 0 {
                break;
            }
            data.extend_from_slice(&chunk[..n]);
            if data.len() as u64 > pin.bytes {
                break;
            }
            progress(data.len() as u64, pin.bytes);
        }
        ensure!(
            hex::encode(Sha256::digest(&data)) == pin.sha256,
            "{from} is not the file that this version was made with"
        );
        Ok(data)
    }

    /// The archive has one directory, with the name of the SDK.
    fn unpack(&self, archive: &[u8], target: &str, dir: &Path) -> Result<()> {
        let staging = dir.with_extension("new");
        let _ = std::fs::remove_dir_all(&staging);
        let unpack = || -> Result<()> {
            std::fs::create_dir_all(&staging)?;
            tar::Archive::new(GzDecoder::new(archive)).unpack(&staging)?;
            let _ = std::fs::remove_dir_all(dir);
            std::fs::rename(staging.join(target), dir)?;
            Ok(())
        };
        let done = unpack().with_context(|| format!("unpacking the SDK into {}", dir.display()));
        let _ = std::fs::remove_dir_all(&staging);
        done
    }

    /// Those of older versions: each has some 80 MB.
    fn remove_others(&self, pins: &BTreeMap<String, Pin>) {
        for entry in std::fs::read_dir(&self.cache)
            .into_iter()
            .flatten()
            .flatten()
        {
            let name = entry.file_name();
            if !pins.values().any(|pin| name == pin.sha256.as_str()) {
                let _ = std::fs::remove_dir_all(entry.path());
            }
        }
    }
}

fn installed(target: &str) -> Result<PathBuf> {
    let places = [
        mf_linker::default_sdk_cache_dir(),
        // Made by scripts/package-sdk.sh
        Some(PathBuf::from("dist/sdks")),
    ];
    let mut dirs = places.into_iter().flatten().map(|dir| dir.join(target));
    match dirs.find(|dir| dir.join(SDK_MANIFEST_FILE).is_file()) {
        Some(dir) => Ok(dir),
        None => bail!("there is no SDK {target}: unpack it into ~/.matterforge/sdk/{target}"),
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    fn archive(target: &str) -> Vec<u8> {
        let gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        let mut tar = tar::Builder::new(gz);
        let mut header = tar::Header::new_gnu();
        header.set_size(2);
        header.set_mode(0o644);
        let path = format!("{target}/{SDK_MANIFEST_FILE}");
        tar.append_data(&mut header, path, &b"{}"[..]).unwrap();
        tar.into_inner().unwrap().finish().unwrap()
    }

    #[test]
    fn only_the_pinned_archive_is_used_and_only_fetched_once() {
        let dir = std::env::temp_dir().join(format!("mf-sdks-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("cache/sdks/older")).unwrap();
        let (good, list, file) = (archive("lamp"), dir.join("sdks.json"), dir.join("lamp.tgz"));
        let sha256 = hex::encode(Sha256::digest(&good));
        let pins = serde_json::json!({
            "lamp": { "sha256": sha256, "bytes": good.len(), "from": "lamp.tgz" }
        });
        std::fs::write(&list, pins.to_string()).unwrap();
        let sdks = Sdks::open(Some(&list), &dir.join("cache")).unwrap();
        let get = || sdks.get("lamp", &|_, _| {});

        for bad in [archive("other"), [good.clone(), vec![0; 100]].concat()] {
            std::fs::write(&file, bad).unwrap();
            let error = get().unwrap_err().to_string();
            assert!(error.contains("not the file"), "{error}");
        }
        std::fs::write(&file, &good).unwrap();
        let seen = Cell::new(0);
        let found = sdks.get("lamp", &|n, _| seen.set(n)).unwrap();
        assert!(found.join(SDK_MANIFEST_FILE).is_file());
        assert_eq!(seen.get(), good.len() as u64);
        assert!(!dir.join("cache/sdks/older").exists());

        std::fs::remove_file(&file).unwrap();
        assert_eq!(get().unwrap(), found, "from the cache");
        assert!(sdks.get("unknown", &|_, _| {}).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
