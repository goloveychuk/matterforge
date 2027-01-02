//! The prebuilt SDK of one chip and radio, made by `scripts/package-sdk.sh`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
#[cfg(feature = "native")]
use std::process::Command;
#[cfg(feature = "native")]
use std::time::{Duration, Instant};

use serde::Deserialize;

use crate::LinkerError;
#[cfg(feature = "native")]
use crate::{run_tool, which};

pub const SDK_MANIFEST_FILE: &str = "sdk-manifest.json";
/// `features` entry: the firmware drives pwm / ac_dimmer outputs from OnOff + CurrentLevel (`link_ep`).
pub const SDK_FEATURE_LIGHT_LINK: &str = "light_link";
/// `features` entry: the `ac_dimmer` bus kind (chips with MCPWM).
pub const SDK_FEATURE_AC_DIMMER: &str = "ac_dimmer";
#[cfg(feature = "native")]
const DEFAULT_LD: &str = "riscv32-esp-elf-ld";

/// As in ESP-IDF's `flasher_args.json`.
#[derive(Debug, Clone, Deserialize)]
pub struct FlashSettings {
    pub flash_mode: String,
    pub flash_size: String,
    pub flash_freq: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct FlashLayout {
    pub settings: FlashSettings,
    /// The images and their offsets, in hex. `firmware.bin` is the one that is linked, the others are in the SDK.
    pub files: BTreeMap<String, String>,
}

impl FlashLayout {
    pub fn offset(&self, file: &str) -> Result<u32, LinkerError> {
        let offset = self.files.get(file);
        offset
            .and_then(|hex| u32::from_str_radix(hex.strip_prefix("0x")?, 16).ok())
            .ok_or_else(|| LinkerError::Sdk(format!("flash.files.{file}: bad offset {offset:?}")))
    }
}

/// Capacities of the firmware's JS VM.
#[derive(Debug, Clone, Deserialize)]
pub struct VmLimits {
    /// Largest bytecode image the VM loads.
    pub bytecode_max_bytes: usize,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SdkLimits {
    /// Device endpoints beyond the root and aggregator endpoints.
    pub max_device_endpoints: usize,
}

/// What we use of `sdk-manifest.json`.
#[derive(Debug, Clone, Deserialize)]
pub struct SdkManifest {
    pub schema: u32,
    /// SDK name `<chip>-<radio>[-debug]`.
    pub sdk: String,
    pub chip: String,
    pub radio: String,
    pub idf_version: String,
    pub esp_matter_version: String,
    pub mquickjs_bc_version: u16,
    /// Hex `MF_STDLIB_FINGERPRINT` the firmware archives were built with.
    pub stdlib_fingerprint: String,
    /// Size of `ota_0` and `ota_1`.
    pub ota_slot_bytes: usize,
    pub link_rsp: String,
    /// The line of `link_rsp` that stands for `device_manifest.o`.
    pub manifest_placeholder: String,
    pub ld_rel_path: String,
    pub flash: FlashLayout,
    pub vm: VmLimits,
    pub limits: SdkLimits,
    /// Optional firmware features (`SDK_FEATURE_*`).
    pub features: Vec<String>,
    /// Directory the manifest was loaded from.
    #[serde(skip)]
    pub root: PathBuf,
}

impl SdkManifest {
    pub fn load(sdk_dir: &Path) -> Result<Self, LinkerError> {
        let path = sdk_dir.join(SDK_MANIFEST_FILE);
        let text = std::fs::read_to_string(&path)
            .map_err(|e| LinkerError::Sdk(format!("cannot read {}: {e}", path.display())))?;
        let mut m =
            Self::parse(&text).map_err(|e| LinkerError::Sdk(format!("{}: {e}", path.display())))?;
        m.root = sdk_dir.to_path_buf();
        Ok(m)
    }

    /// The text of a `sdk-manifest.json`, without the files next to it.
    pub fn parse(text: &str) -> Result<Self, LinkerError> {
        serde_json::from_str(text).map_err(|e| LinkerError::Sdk(e.to_string()))
    }

    /// Reject SDKs whose firmware was built against a different mquickjs stdlib.
    pub fn check_toolchain(&self) -> Result<(), LinkerError> {
        if self.schema != 1 {
            return Err(LinkerError::Sdk(format!(
                "unsupported {SDK_MANIFEST_FILE} schema {}",
                self.schema
            )));
        }
        let expected = mf_bundle::MF_STDLIB_FINGERPRINT_HEX.trim();
        if self.stdlib_fingerprint != expected {
            return Err(LinkerError::Sdk(format!(
                "SDK stdlib fingerprint {} does not match this matterforge ({expected}); \
                 install the SDK release matching your CLI",
                self.stdlib_fingerprint
            )));
        }
        if self.mquickjs_bc_version != mf_bundle::JS_BYTECODE_VERSION_32 {
            return Err(LinkerError::Sdk(format!(
                "SDK mquickjs bytecode version {:#06x} != {:#06x}",
                self.mquickjs_bc_version,
                mf_bundle::JS_BYTECODE_VERSION_32
            )));
        }
        Ok(())
    }

    /// Reject a build the firmware could not load: bytecode larger than `vm.bytecode_max_bytes` or more device
    /// endpoints than `limits.max_device_endpoints`.
    pub fn check_limits(
        &self,
        bytecode_len: usize,
        endpoint_count: usize,
    ) -> Result<(), LinkerError> {
        let max = self.vm.bytecode_max_bytes;
        if bytecode_len > max {
            return Err(LinkerError::Sdk(format!(
                "the compiled device logic is {bytecode_len} bytes of JS bytecode, but the {} SDK holds at most \
                 {max} bytes (vm.bytecode_max_bytes): simplify the lambdas or use an SDK with a larger VM",
                self.sdk
            )));
        }
        let max = self.limits.max_device_endpoints;
        if endpoint_count > max {
            return Err(LinkerError::Sdk(format!(
                "the device has {endpoint_count} endpoints, but the {} SDK supports at most {max} device \
                 endpoints (limits.max_device_endpoints): remove endpoints or use an SDK with more",
                self.sdk
            )));
        }
        Ok(())
    }

    /// Reject a build that needs firmware `features` this SDK was built without.
    pub fn check_features(&self, needed: &[&str]) -> Result<(), LinkerError> {
        let missing: Vec<&str> = needed
            .iter()
            .copied()
            .filter(|n| !self.features.iter().any(|f| f == n))
            .collect();
        if missing.is_empty() {
            return Ok(());
        }
        Err(LinkerError::Sdk(format!(
            "the device needs {}, but the {} Core SDK does not list it (features in {SDK_MANIFEST_FILE}): this Core SDK \
             is too old for the device and must be updated, or rebuilt with scripts/package-sdk.sh",
            missing.join(" and "),
            self.sdk
        )))
    }

    /// `explicit`, or the first of these that is there: `$MATTERFORGE_LD`, `~/.matterforge/bin/riscv32-esp-elf-ld`, what
    /// scripts/build-ld.sh made, the one in the SDK, which is for Linux with glibc, and `riscv32-esp-elf-ld` from `PATH`.
    #[cfg(feature = "native")]
    pub fn ld_path(&self, explicit: Option<&Path>) -> Result<PathBuf, LinkerError> {
        let own = [
            explicit.map(Path::to_path_buf),
            std::env::var_os("MATTERFORGE_LD").map(PathBuf::from),
            home_dir().map(|home| home.join("bin").join(DEFAULT_LD)),
            Some(PathBuf::from(format!(
                "dist/ld/ld-{}-{}",
                std::env::consts::ARCH,
                std::env::consts::OS
            ))),
        ];
        if let Some(ld) = own.into_iter().flatten().find(|ld| ld.is_file()) {
            return Ok(ld);
        }
        let of_sdk = self.root.join(&self.ld_rel_path);
        // The tests have a script there
        let runs = |p: &Path| cfg!(target_os = "linux") || !is_elf(p);
        if of_sdk.is_file() && runs(&of_sdk) {
            return Ok(of_sdk);
        }
        which(DEFAULT_LD).ok_or_else(|| LinkerError::ToolNotFound {
            tool: DEFAULT_LD.into(),
            hint: format!(
                "build it with scripts/build-ld.sh and copy it to ~/.matterforge/bin (the SDK at {} has none)",
                self.root.display()
            ),
        })
    }
}

#[cfg(feature = "native")]
fn is_elf(path: &Path) -> bool {
    let mut magic = [0; 4];
    std::fs::File::open(path)
        .and_then(|mut file| std::io::Read::read_exact(&mut file, &mut magic))
        .is_ok_and(|()| magic == *b"\x7fELF")
}

/// `$MATTERFORGE_HOME` or `~/.matterforge`.
fn home_dir() -> Option<PathBuf> {
    if let Some(h) = std::env::var_os("MATTERFORGE_HOME") {
        return Some(PathBuf::from(h));
    }
    std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".matterforge"))
}

/// `$MATTERFORGE_HOME/sdk` or `~/.matterforge/sdk`.
pub fn default_sdk_cache_dir() -> Option<PathBuf> {
    home_dir().map(|home| home.join("sdk"))
}

/// Resolve the SDK to link against: explicit `--sdk`, `$MATTERFORGE_SDK`, then the cache
/// (`<cache>/<chip>-<radio>`). Returns `None` if nothing with a `sdk-manifest.json` exists.
pub fn resolve_sdk_dir(explicit: Option<&Path>, chip: &str, radio: &str) -> Option<PathBuf> {
    let candidates = [
        explicit.map(Path::to_path_buf),
        std::env::var_os("MATTERFORGE_SDK").map(PathBuf::from),
        default_sdk_cache_dir().map(|d| d.join(format!("{chip}-{radio}"))),
    ];
    candidates
        .into_iter()
        .flatten()
        .find(|d| d.join(SDK_MANIFEST_FILE).is_file())
}

#[cfg(feature = "native")]
#[derive(Debug, Clone)]
pub struct LinkReport {
    pub elf: PathBuf,
    /// The time that ld took.
    pub duration: Duration,
}

#[cfg(feature = "native")]
fn rsp_quote(p: &Path) -> String {
    let s = p.to_string_lossy();
    if s.chars()
        .all(|c| c.is_ascii_alphanumeric() || "/._-+@:=,".contains(c))
    {
        s.into_owned()
    } else {
        format!("'{}'", s.replace('\'', "'\\''"))
    }
}

#[cfg(feature = "native")]
fn absolute(p: &Path) -> Result<PathBuf, LinkerError> {
    Ok(if p.is_absolute() {
        p.to_path_buf()
    } else {
        std::env::current_dir()?.join(p)
    })
}

/// Link `firmware.elf` = prebuilt SDK archives + `device_manifest.o` via `ld @link.rsp`
/// (run from the SDK root, so `link.rsp` may use SDK-relative paths).
#[cfg(feature = "native")]
pub fn link_firmware(
    sdk: &SdkManifest,
    ld: Option<&Path>,
    manifest_obj: &Path,
    out_elf: &Path,
) -> Result<LinkReport, LinkerError> {
    let ld = absolute(&sdk.ld_path(ld)?)?;
    let object = rsp_quote(&absolute(manifest_obj)?);
    let elf = absolute(out_elf)?;

    let path = sdk.root.join(&sdk.link_rsp);
    let rsp = std::fs::read_to_string(&path)
        .map_err(|e| LinkerError::Sdk(format!("cannot read {}: {e}", path.display())))?;
    let slot = &sdk.manifest_placeholder;
    let mut lines: Vec<&str> = rsp.lines().collect();
    let line = lines
        .iter_mut()
        .find(|line| *line == slot)
        .ok_or_else(|| LinkerError::Sdk(format!("{} has no line `{slot}`", path.display())))?;
    *line = &object;
    let resolved = elf.with_extension("link.rsp");
    std::fs::write(&resolved, lines.join("\n"))?;

    let start = Instant::now();
    run_tool(
        Command::new(ld)
            .current_dir(&sdk.root)
            .arg(format!("@{}", resolved.display()))
            .arg("-o")
            .arg(&elf),
    )?;
    Ok(LinkReport {
        elf,
        duration: start.elapsed(),
    })
}
