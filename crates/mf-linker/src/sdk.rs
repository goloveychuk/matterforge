//! Prebuilt `chip × radio` SDK (`sdk-manifest.json` + stripped `.a` archives + `link.rsp` + GNU `ld`).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
#[cfg(feature = "native")]
use std::process::Command;
use std::time::Duration;
#[cfg(feature = "native")]
use std::time::Instant;

use serde::{Deserialize, Serialize};

use crate::LinkerError;
#[cfg(feature = "native")]
use crate::{run_tool, which};

pub const SDK_MANIFEST_FILE: &str = "sdk-manifest.json";
/// Optional token in `link.rsp` marking where `device_manifest.o` goes. Without it, the
/// object is placed first so its `wrap_*` references are resolved from the archives that follow.
pub const MANIFEST_OBJ_PLACEHOLDER: &str = "@DEVICE_MANIFEST_O@";
/// `features` entry: the firmware drives pwm / ac_dimmer outputs from OnOff + CurrentLevel (`link_ep`).
pub const SDK_FEATURE_LIGHT_LINK: &str = "light_link";
/// `features` entry: the `ac_dimmer` bus kind (chips with MCPWM).
pub const SDK_FEATURE_AC_DIMMER: &str = "ac_dimmer";
#[cfg(feature = "native")]
const DEFAULT_LD: &str = "riscv32-esp-elf-ld";

fn default_schema() -> u32 {
    1
}
fn default_chip() -> String {
    "esp32c6".into()
}
fn default_radio() -> String {
    "wifi".into()
}
fn default_link_rsp() -> String {
    "link.rsp".into()
}
fn default_pt_offset() -> u32 {
    0x8000
}
fn default_app_offset() -> u32 {
    0x20000
}
fn default_flash_size() -> String {
    "4mb".into()
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FlashSettingsOverride {
    #[serde(default, alias = "flash_size")]
    pub flash_size: Option<String>,
    #[serde(default, alias = "flash_mode")]
    pub flash_mode: Option<String>,
    #[serde(default, alias = "flash_freq")]
    pub flash_freq: Option<String>,
}

/// Flash images and offsets shipped with the SDK.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FlashLayout {
    #[serde(default, alias = "bootloader_bin")]
    pub bootloader: Option<String>,
    #[serde(default, alias = "bootloader_offset")]
    pub bootloader_offset: u32,
    #[serde(default, alias = "partition_table")]
    pub partition_table: Option<String>,
    #[serde(default = "default_pt_offset", alias = "partition_table_offset")]
    pub partition_table_offset: u32,
    #[serde(default = "default_app_offset", alias = "app_offset")]
    pub app_offset: u32,
    #[serde(default = "default_flash_size", alias = "flash_size")]
    pub flash_size: String,
    #[serde(default, alias = "flash_mode")]
    pub flash_mode: Option<String>,
    #[serde(default, alias = "flash_freq")]
    pub flash_freq: Option<String>,
    #[serde(default)]
    pub settings: Option<FlashSettingsOverride>,
    #[serde(default, alias = "ota_data")]
    pub ota_data: Option<String>,
    #[serde(default, alias = "ota_data_offset")]
    pub ota_data_offset: Option<u32>,
    /// `scripts/package-sdk.sh` layout: `{ "bootloader.bin": "0x0", "firmware.bin": "0x20000", ... }`.
    #[serde(default)]
    pub files: BTreeMap<String, String>,
}

impl FlashLayout {
    /// Folds the packaged `files` / `settings` form into the flat fields the flasher reads.
    fn normalize(&mut self) -> Result<(), LinkerError> {
        for (name, off) in &self.files {
            let hex = off.trim().trim_start_matches("0x").trim_start_matches("0X");
            let off = u32::from_str_radix(hex, 16)
                .map_err(|_| LinkerError::Sdk(format!("flash.files.{name}: bad offset `{off}`")))?;
            match name.as_str() {
                "bootloader.bin" => {
                    self.bootloader.get_or_insert_with(|| name.clone());
                    self.bootloader_offset = off;
                }
                "partition-table.bin" => {
                    self.partition_table.get_or_insert_with(|| name.clone());
                    self.partition_table_offset = off;
                }
                "ota_data_initial.bin" => {
                    self.ota_data.get_or_insert_with(|| name.clone());
                    self.ota_data_offset = Some(off);
                }
                "firmware.bin" => self.app_offset = off,
                _ => {}
            }
        }
        if let Some(s) = &self.settings {
            if let Some(size) = &s.flash_size {
                self.flash_size = size.clone();
            }
            if self.flash_mode.is_none() {
                self.flash_mode = s.flash_mode.clone();
            }
            if self.flash_freq.is_none() {
                self.flash_freq = s.flash_freq.clone();
            }
        }
        Ok(())
    }
}

impl Default for FlashLayout {
    fn default() -> Self {
        Self {
            bootloader: None,
            bootloader_offset: 0,
            partition_table: None,
            partition_table_offset: default_pt_offset(),
            app_offset: default_app_offset(),
            flash_size: default_flash_size(),
            flash_mode: None,
            flash_freq: None,
            settings: None,
            ota_data: None,
            ota_data_offset: None,
            files: BTreeMap::new(),
        }
    }
}

fn deserialize_ld_opt<'de, D>(de: D) -> Result<Option<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let val = serde_json::Value::deserialize(de)?;
    Ok(match val {
        serde_json::Value::String(s) => Some(s),
        _ => None, // `scripts/package-sdk.sh` puts metadata under `"ld": { ... }` and path under `"ld_rel_path"`
    })
}

/// Capacities of the firmware's JS VM (`vm` in `sdk-manifest.json`). The whole block is absent in older manifests.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VmLimits {
    #[serde(default, alias = "arena_bytes")]
    pub arena_bytes: Option<u32>,
    /// Largest bytecode image the VM loads (`MF_VM_BC_MAX_SIZE`).
    #[serde(default, alias = "bytecode_max_bytes")]
    pub bytecode_max_bytes: Option<u32>,
    /// `"static"` (`.bss` buffer) or `"heap"` (exact-size allocation).
    #[serde(default, alias = "bytecode_storage")]
    pub bytecode_storage: Option<String>,
}

/// Product limits of the firmware (`limits` in `sdk-manifest.json`; absent in older manifests).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SdkLimits {
    /// Device endpoints beyond the root and aggregator endpoints.
    #[serde(default, alias = "max_device_endpoints")]
    pub max_device_endpoints: Option<u16>,
}

/// `sdk-manifest.json` (accepts camelCase or snake_case keys).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SdkManifest {
    #[serde(default = "default_schema", alias = "schema_version")]
    pub schema_version: u32,
    /// SDK name `<chip>-<radio>[-debug]` (`scripts/package-sdk.sh`).
    #[serde(default)]
    pub sdk: Option<String>,
    #[serde(default = "default_chip")]
    pub chip: String,
    #[serde(default = "default_radio")]
    pub radio: String,
    #[serde(default, alias = "idf_version")]
    pub idf_version: Option<String>,
    #[serde(default, alias = "esp_matter_version")]
    pub esp_matter_version: Option<String>,
    #[serde(default, alias = "mquickjs_commit")]
    pub mquickjs_commit: Option<String>,
    /// Hex `MF_STDLIB_FINGERPRINT` the firmware archives were built with.
    #[serde(default, alias = "stdlib_fingerprint")]
    pub stdlib_fingerprint: Option<String>,
    #[serde(default, alias = "mquickjs_bc_version")]
    pub mquickjs_bc_version: Option<u16>,
    /// GNU `ld`, relative to the SDK root (falls back to `riscv32-esp-elf-ld` on `PATH`).
    #[serde(default, deserialize_with = "deserialize_ld_opt")]
    pub ld: Option<String>,
    #[serde(default, alias = "ld_rel_path")]
    pub ld_rel_path: Option<String>,
    #[serde(default = "default_link_rsp", alias = "link_rsp")]
    pub link_rsp: String,
    #[serde(default)]
    pub flash: FlashLayout,
    /// The line of `link.rsp` that stands for `device_manifest.o`.
    #[serde(default, alias = "manifest_placeholder")]
    pub manifest_placeholder: Option<String>,
    /// Size of `ota_0` and `ota_1`.
    #[serde(default, alias = "ota_slot_bytes")]
    pub ota_slot_bytes: Option<u32>,
    #[serde(default)]
    pub vm: VmLimits,
    #[serde(default)]
    pub limits: SdkLimits,
    /// Optional firmware features (`SDK_FEATURE_*`); older manifests list none.
    #[serde(default)]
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
        let mut m: SdkManifest =
            serde_json::from_str(text).map_err(|e| LinkerError::Sdk(e.to_string()))?;
        m.flash.normalize()?;
        Ok(m)
    }

    /// Reject SDKs whose firmware was built against a different mquickjs stdlib.
    pub fn check_toolchain(&self) -> Result<(), LinkerError> {
        if self.schema_version != 1 {
            return Err(LinkerError::Sdk(format!(
                "unsupported sdk-manifest schemaVersion {}",
                self.schema_version
            )));
        }
        if let Some(fp) = &self.stdlib_fingerprint {
            let expected = hex_lower(&mf_bundle::MF_STDLIB_FINGERPRINT);
            if !fp.trim().eq_ignore_ascii_case(&expected) {
                return Err(LinkerError::Sdk(format!(
                    "SDK stdlib fingerprint {fp} does not match this matterforge ({expected}); \
                     install the SDK release matching your CLI"
                )));
            }
        }
        if let Some(v) = self.mquickjs_bc_version {
            if v != mf_bundle::JS_BYTECODE_VERSION_32 {
                return Err(LinkerError::Sdk(format!(
                    "SDK mquickjs bytecode version {v:#06x} != {:#06x}",
                    mf_bundle::JS_BYTECODE_VERSION_32
                )));
            }
        }
        Ok(())
    }

    /// The SDK name for messages: the manifest's `sdk`, else `<chip>-<radio>`.
    pub fn name(&self) -> String {
        self.sdk
            .clone()
            .unwrap_or_else(|| format!("{}-{}", self.chip, self.radio))
    }

    /// Reject a build the firmware could not load: bytecode larger than `vm.bytecode_max_bytes` or more device
    /// endpoints than `limits.max_device_endpoints`. Limits absent from the manifest (older SDKs) are not checked.
    pub fn check_limits(
        &self,
        bytecode_len: usize,
        endpoint_count: usize,
    ) -> Result<(), LinkerError> {
        if let Some(max) = self.vm.bytecode_max_bytes {
            if bytecode_len > max as usize {
                return Err(LinkerError::Sdk(format!(
                    "the compiled device logic is {bytecode_len} bytes of JS bytecode, but the {} SDK holds at most \
                     {max} bytes (vm.bytecode_max_bytes): simplify the lambdas or use an SDK with a larger VM",
                    self.name()
                )));
            }
        }
        if let Some(max) = self.limits.max_device_endpoints {
            if endpoint_count > max as usize {
                return Err(LinkerError::Sdk(format!(
                    "the device has {endpoint_count} endpoints, but the {} SDK supports at most {max} device \
                     endpoints (limits.max_device_endpoints): remove endpoints or use an SDK with more",
                    self.name()
                )));
            }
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
            self.name()
        )))
    }

    pub fn link_rsp_path(&self) -> PathBuf {
        self.root.join(&self.link_rsp)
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
        let of_sdk = self.ld.as_deref().or(self.ld_rel_path.as_deref());
        // The tests have a script there
        let runs = |p: &Path| cfg!(target_os = "linux") || !is_elf(p);
        if let Some(ld) = of_sdk {
            let p = self.root.join(ld);
            if p.is_file() && runs(&p) {
                return Ok(p);
            }
        }
        which(DEFAULT_LD).ok_or_else(|| LinkerError::ToolNotFound {
            tool: DEFAULT_LD.into(),
            hint: format!(
                "build it with scripts/build-ld.sh and copy it to ~/.matterforge/bin (the SDK at {} has none)",
                self.root.display()
            ),
        })
    }

    pub fn file(&self, rel: &Option<String>) -> Option<PathBuf> {
        rel.as_ref()
            .map(|r| self.root.join(r))
            .filter(|p| p.is_file())
    }
}

#[cfg(feature = "native")]
fn is_elf(path: &Path) -> bool {
    let mut magic = [0; 4];
    std::fs::File::open(path)
        .and_then(|mut file| std::io::Read::read_exact(&mut file, &mut magic))
        .is_ok_and(|()| magic == *b"\x7fELF")
}

fn hex_lower(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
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

#[derive(Debug, Clone)]
pub struct LinkReport {
    pub elf: PathBuf,
    pub elf_size: u64,
    pub duration: Duration,
    pub command: String,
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
    sdk.check_toolchain()?;
    let ld = absolute(&sdk.ld_path(ld)?)?;
    let manifest_obj = absolute(manifest_obj)?;
    let out_elf = absolute(out_elf)?;
    if let Some(parent) = out_elf.parent() {
        std::fs::create_dir_all(parent)?;
    }

    let rsp = std::fs::read_to_string(sdk.link_rsp_path()).map_err(|e| {
        LinkerError::Sdk(format!(
            "cannot read {}: {e}",
            sdk.link_rsp_path().display()
        ))
    })?;
    let slot = sdk
        .manifest_placeholder
        .as_deref()
        .unwrap_or(MANIFEST_OBJ_PLACEHOLDER);
    let mut cmd = Command::new(&ld);
    cmd.current_dir(&sdk.root);
    if rsp.lines().any(|line| line.trim() == slot) {
        let object = rsp_quote(&manifest_obj);
        let lines = rsp.lines().map(|line| match line.trim() == slot {
            true => object.as_str(),
            false => line,
        });
        let resolved = out_elf.with_extension("link.rsp");
        std::fs::write(&resolved, lines.collect::<Vec<_>>().join("\n"))?;
        cmd.arg(format!("@{}", resolved.display()));
    } else {
        cmd.arg(&manifest_obj)
            .arg(format!("@{}", sdk.link_rsp_path().display()));
    }
    cmd.arg("-o").arg(&out_elf);

    let start = Instant::now();
    let command = format!("{cmd:?}");
    run_tool(&mut cmd)?;
    let elf_size = std::fs::metadata(&out_elf)
        .map_err(|e| {
            LinkerError::Sdk(format!(
                "ld reported success but {} is missing: {e}",
                out_elf.display()
            ))
        })?
        .len();
    Ok(LinkReport {
        elf: out_elf,
        elf_size,
        duration: start.elapsed(),
        command,
    })
}
