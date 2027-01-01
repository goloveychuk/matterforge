//! Firmware images that devices run, to send them updates as a delta. Files by [`firmware_id`], so a name never lies.

use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::delta::firmware_id;

pub struct FirmwareStore {
    dir: PathBuf,
}

impl FirmwareStore {
    /// `dir` is created with the first image.
    pub fn new(dir: &Path) -> Self {
        Self {
            dir: dir.to_path_buf(),
        }
    }

    fn path(&self, id: &str) -> PathBuf {
        self.dir.join(format!("{id}.bin"))
    }

    /// Returns the id, in hex.
    pub fn put(&self, firmware: &[u8]) -> io::Result<String> {
        let id =
            firmware_id(firmware).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        let id = hex::encode(id);
        let path = self.path(&id);
        if self.get(&id).is_none() {
            fs::create_dir_all(&self.dir)?;
            let tmp = path.with_extension("tmp");
            fs::write(&tmp, firmware)?;
            fs::rename(&tmp, &path)?;
        }
        Ok(id)
    }

    /// `None` also for a file that is damaged.
    pub fn get(&self, id: &str) -> Option<Vec<u8>> {
        let is_id = id.len() == 64 && id.bytes().all(|b| b.is_ascii_hexdigit());
        let firmware = fs::read(self.path(is_id.then_some(id)?)).ok()?;
        let found = hex::encode(firmware_id(&firmware).ok()?);
        found.eq_ignore_ascii_case(id).then_some(firmware)
    }

    /// Deletes all others.
    pub fn keep(&self, ids: &HashSet<String>) {
        for path in self.files() {
            let id = path.file_stem().and_then(|s| s.to_str());
            if !id.is_some_and(|id| ids.contains(id)) {
                let _ = fs::remove_file(path);
            }
        }
    }

    /// Deletes all but the `n` that were stored last.
    pub fn keep_newest(&self, n: usize) {
        let mut files = self.files();
        files.sort_by_key(|p| std::cmp::Reverse(fs::metadata(p).and_then(|m| m.modified()).ok()));
        for path in files.into_iter().skip(n) {
            let _ = fs::remove_file(path);
        }
    }

    fn files(&self) -> Vec<PathBuf> {
        let Ok(files) = fs::read_dir(&self.dir) else {
            return Vec::new();
        };
        let files = files.flatten().map(|f| f.path());
        files
            .filter(|p| p.extension().is_some_and(|e| e == "bin"))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use sha2::{Digest, Sha256};

    use super::*;

    #[test]
    fn only_intact_images_come_back() {
        let dir = std::env::temp_dir().join(format!("mf-firmware-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let store = FirmwareStore::new(&dir);
        let image = |fill: u8| {
            let mut image = vec![fill; 100];
            (image[0], image[23]) = (0xE9, 1);
            let id = Sha256::digest(&image);
            image.extend(id);
            image
        };
        let a = store.put(&image(1)).unwrap();
        let b = store.put(&image(2)).unwrap();
        assert_eq!(store.get(&a).unwrap(), image(1));
        assert!(store.put(b"junk").is_err());
        assert!(store.get("../../etc/passwd").is_none());

        fs::write(store.path(&b), b"cut").unwrap();
        assert!(store.get(&b).is_none());
        store.put(&image(2)).unwrap();
        assert!(store.get(&b).is_some(), "repaired");

        store.keep(&HashSet::from([b.clone()]));
        assert!(store.get(&a).is_none() && store.get(&b).is_some());
        store.keep_newest(0);
        assert!(store.get(&b).is_none());
        fs::remove_dir_all(&dir).unwrap();
    }
}
