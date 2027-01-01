//! Project layout helpers: scaffolding, signing keys and the persisted bundle sequence.

use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use mf_bundle::SigningKey;

pub const STATE_DIR: &str = ".matterforge";
pub const KEY_FILE: &str = "signing.key";
pub const SEQ_FILE: &str = "bundle_seq";
const PAIRING_DIR: &str = "pairing";

pub struct Project {
    root: PathBuf,
}

impl Project {
    pub fn new(root: &Path) -> Self {
        Self {
            root: root.to_path_buf(),
        }
    }

    pub fn state_dir(&self) -> PathBuf {
        self.root.join(STATE_DIR)
    }

    pub fn signing_key(&self, explicit: Option<&Path>) -> Result<SigningKey> {
        let path = explicit
            .map(Path::to_path_buf)
            .unwrap_or_else(|| self.state_dir().join(KEY_FILE));
        if !path.is_file() {
            bail!(
                "signing key {} not found — run `matterforge keygen --out {}` (and provision its public key into the device)",
                path.display(),
                path.display()
            );
        }
        mf_bundle::load_signing_key(&path).with_context(|| format!("loading {}", path.display()))
    }

    /// Strictly monotonic anti-rollback counter: `max(last + 1, unix seconds)`, persisted.
    pub fn next_bundle_seq(&self) -> Result<u64> {
        let path = self.state_dir().join(SEQ_FILE);
        let last = std::fs::read_to_string(&path)
            .ok()
            .and_then(|s| s.trim().parse::<u64>().ok())
            .unwrap_or(0);
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let seq = (last + 1).max(now);
        std::fs::create_dir_all(self.state_dir())?;
        std::fs::write(&path, format!("{seq}\n")).with_context(|| path.display().to_string())?;
        Ok(seq)
    }

    /// The Matter passcode and discriminator of this project's device: random, and the same for every build. With the
    /// public default passcode, anyone in the network could join whenever the device is in pairing mode.
    pub fn pairing_credentials(&self) -> Result<(u32, u16)> {
        let dir = self.state_dir().join(PAIRING_DIR);
        let path = dir.join("code");
        if path.exists() {
            let text = std::fs::read_to_string(&path)?;
            let parse = || {
                let (passcode, discriminator) = text.trim().split_once(' ')?;
                let (p, d) = (passcode.parse().ok()?, discriminator.parse().ok()?);
                (mf_bundle::is_valid_matter_passcode(p) && d <= 0x0FFF).then_some((p, d))
            };
            return parse().with_context(|| {
                format!("{} is damaged: delete it to get a new code", path.display())
            });
        }
        let (passcode, discriminator) = loop {
            let mut r = [0u8; 6];
            getrandom::fill(&mut r).map_err(|e| anyhow::anyhow!("no random numbers: {e}"))?;
            let passcode = u32::from_le_bytes([r[0], r[1], r[2], r[3]]) % 100_000_000;
            if mf_bundle::is_valid_matter_passcode(passcode) {
                break (passcode, u16::from_le_bytes([r[4], r[5]]) & 0x0FFF);
            }
        };
        self.set_pairing_credentials(passcode, discriminator)?;
        Ok((passcode, discriminator))
    }

    pub fn set_pairing_credentials(&self, passcode: u32, discriminator: u16) -> Result<()> {
        if !mf_bundle::is_valid_matter_passcode(passcode) || discriminator > 0x0FFF {
            bail!("not a Matter pairing code");
        }
        let dir = self.state_dir().join(PAIRING_DIR);
        let path = dir.join("code");
        std::fs::create_dir_all(&dir)?;
        // Projects from before this file do not ignore it
        std::fs::write(dir.join(".gitignore"), "*\n")?;
        std::fs::write(&path, format!("{passcode} {discriminator}\n"))
            .with_context(|| path.display().to_string())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
        }
        Ok(())
    }

    /// For `info`: look for `.matterforge/signing.key` next to a `logic.lbc` (build dir) or in cwd.
    pub fn discover_key_near(lbc: &Path) -> Option<SigningKey> {
        let abs = std::fs::canonicalize(lbc).ok()?;
        abs.ancestors()
            .skip(1)
            .flat_map(|d| [d.join(KEY_FILE), d.join(STATE_DIR).join(KEY_FILE)])
            .chain(std::iter::once(PathBuf::from(STATE_DIR).join(KEY_FILE)))
            .find(|p| p.is_file())
            .and_then(|p| mf_bundle::load_signing_key(&p).ok())
    }
}

/// Generate and persist a new key (hex seed, mode 0600 on Unix).
pub fn write_new_key(path: &Path) -> Result<SigningKey> {
    let key = mf_bundle::generate_keypair();
    write_key(path, &key)?;
    Ok(key)
}

pub fn write_key(path: &Path, key: &SigningKey) -> Result<()> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, format!("{}\n", mf_bundle::signing_key_to_hex(key)))
        .with_context(|| path.display().to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    }
    std::fs::write(
        path.with_extension("pub"),
        format!("{}\n", mf_bundle::verifying_key_hex(&key.verifying_key())),
    )?;
    Ok(())
}

/// Uses the API shared by `packages/sdk` and the SDK embedded in this binary.
const DEVICE_TS: &str = r#"import { boards, defineDevice } from "@matterforge/sdk";

export default defineDevice({ name: "__NAME__", board: boards.esp32c6_devkit, radio: "wifi" }, (dev) => {
  const button = dev.gpioIn({ pin: 9, pull: "up", debounceMs: 30 });
  const relay = dev.gpioOut({ pin: 8 });
  const light = dev.matter.onOffLight({ id: "light", name: "Light", output: relay });

  // Lambdas run on the ESP32: everything they use must come through the explicit env bag.
  button.onClick({ light }, (ctx, env) => {
    env.light.toggle();
    ctx.log("toggled at " + ctx.nowMs() + " ms");
  });
});
"#;

const TSCONFIG: &str = r#"{
  "compilerOptions": {
    "target": "ES2022",
    "module": "ESNext",
    "moduleResolution": "Bundler",
    "strict": true,
    "noEmit": true,
    "allowImportingTsExtensions": true,
    "skipLibCheck": true
  },
  "include": ["**/*.ts"]
}
"#;

const GITIGNORE: &str = ".matterforge/build/\n.matterforge/signing.key\n.matterforge/bundle_seq\n";

pub fn init(dir: &Path, name: Option<&str>, force: bool) -> Result<()> {
    std::fs::create_dir_all(dir).with_context(|| dir.display().to_string())?;
    let name = match name {
        Some(n) => n.to_string(),
        None => std::fs::canonicalize(dir)?
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "my-device".into()),
    };
    if name.is_empty() || name.contains('"') || name.contains('\\') {
        bail!("invalid device name `{name}`");
    }
    let files = [
        ("device.ts", DEVICE_TS.replace("__NAME__", &name)),
        ("tsconfig.json", TSCONFIG.to_string()),
        (".gitignore", GITIGNORE.to_string()),
    ];
    for (file, content) in &files {
        let p = dir.join(file);
        if p.exists() && !force {
            println!("kept        {} (exists; --force to overwrite)", p.display());
            continue;
        }
        std::fs::write(&p, content).with_context(|| p.display().to_string())?;
        println!("created     {}", p.display());
    }
    let key_path = dir.join(STATE_DIR).join(KEY_FILE);
    let key = if key_path.exists() && !force {
        println!("kept        {}", key_path.display());
        mf_bundle::load_signing_key(&key_path)?
    } else {
        let k = write_new_key(&key_path)?;
        println!("created     {}", key_path.display());
        k
    };
    println!(
        "public key  {}",
        mf_bundle::verifying_key_hex(&key.verifying_key())
    );
    println!("next: cd {} && matterforge check", dir.display());
    Ok(())
}
