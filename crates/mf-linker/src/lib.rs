//! Firmware without a compiler: [`emit_device_manifest`] writes the object that selects the clusters of a device,
//! [`link_firmware`] runs GNU ld on it and the archives of an [`SdkManifest`], [`elf_to_esp_bin`] makes the app image and
//! [`flash_device`] writes it to a board.
//!
//! What starts processes or uses serial ports is behind the `native` feature: the rest builds for the browser.

mod elf;
#[cfg(feature = "native")]
mod flash;
mod image;
mod sdk;

pub use elf::{elf_sizes, emit_device_manifest, ElfSizes, ENTRY_SIZE, SYM_CLUSTERS, SYM_COUNT};
#[cfg(feature = "native")]
pub use flash::{flash_device, FlashOptions};
pub use image::elf_to_esp_bin;
pub use sdk::{
    default_sdk_cache_dir, resolve_sdk_dir, FlashLayout, FlashSettings, SdkManifest,
    SDK_FEATURE_AC_DIMMER, SDK_FEATURE_LIGHT_LINK, SDK_MANIFEST_FILE,
};
#[cfg(feature = "native")]
pub use sdk::{link_firmware, LinkReport};

/// `logic_a` partition offset (`DESIGN.md §3`).
pub const LOGIC_A_OFFSET: u32 = 0x3E_0000;
/// `fctry` NVS partition (logic verify key, ProductID, commissioning credentials).
pub const FCTRY_OFFSET: u32 = 0x1_8000;
/// A v1 starter cluster: slug, Matter cluster ID and `libcluster_wrappers.a` constructor symbol.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClusterDef {
    pub slug: &'static str,
    pub id: u32,
    pub symbol: &'static str,
}

/// The 12 canonical v1 cluster wrappers (`DESIGN.md §2.1`).
pub const CLUSTERS: [ClusterDef; 12] = [
    ClusterDef {
        slug: "temperature_measurement",
        id: 0x0402,
        symbol: "wrap_temp_sensor",
    },
    ClusterDef {
        slug: "relative_humidity_measurement",
        id: 0x0405,
        symbol: "wrap_humidity_sensor",
    },
    ClusterDef {
        slug: "occupancy_sensing",
        id: 0x0406,
        symbol: "wrap_occupancy_sensor",
    },
    ClusterDef {
        slug: "on_off",
        id: 0x0006,
        symbol: "wrap_on_off",
    },
    ClusterDef {
        slug: "level_control",
        id: 0x0008,
        symbol: "wrap_level_control",
    },
    ClusterDef {
        slug: "color_control",
        id: 0x0300,
        symbol: "wrap_color_control",
    },
    ClusterDef {
        slug: "window_covering",
        id: 0x0102,
        symbol: "wrap_window_covering",
    },
    ClusterDef {
        slug: "fan_control",
        id: 0x0202,
        symbol: "wrap_fan_control",
    },
    ClusterDef {
        slug: "thermostat",
        id: 0x0201,
        symbol: "wrap_thermostat",
    },
    ClusterDef {
        slug: "door_lock",
        id: 0x0101,
        symbol: "wrap_door_lock",
    },
    ClusterDef {
        slug: "electrical_power_measurement",
        id: 0x0090,
        symbol: "wrap_elec_power",
    },
    ClusterDef {
        slug: "switch_cluster",
        id: 0x003B,
        symbol: "wrap_switch",
    },
];

pub fn cluster_by_id(id: u32) -> Option<&'static ClusterDef> {
    CLUSTERS.iter().find(|c| c.id == id)
}

/// `fw_cluster_mask` of `mf_ota_header_t`: bit `i` is set when [`CLUSTERS`]`[i]` is linked.
pub fn cluster_mask<I: IntoIterator<Item = u32>>(ids: I) -> Result<u32, LinkerError> {
    ids.into_iter().try_fold(0u32, |mask, id| {
        let i = CLUSTERS
            .iter()
            .position(|c| c.id == id)
            .ok_or(LinkerError::UnknownCluster(id))?;
        Ok(mask | (1 << i))
    })
}

#[derive(Debug, thiserror::Error)]
pub enum LinkerError {
    #[error("cluster {id:#06x} has no v1 starter wrapper (supported: {list})", id = .0, list = supported_list())]
    UnknownCluster(u32),
    #[error("SDK error: {0}")]
    Sdk(String),
    #[error("`{tool}` not found: {hint}")]
    ToolNotFound { tool: String, hint: String },
    #[error("espflash: {0}")]
    Flash(String),
    #[error("`{cmd}` failed with {status}\n{output}")]
    ToolFailed {
        cmd: String,
        status: String,
        output: String,
    },
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

fn supported_list() -> String {
    CLUSTERS
        .iter()
        .map(|c| c.slug)
        .collect::<Vec<_>>()
        .join(", ")
}

/// Locate an executable on `PATH`.
#[cfg(feature = "native")]
pub(crate) fn which(name: &str) -> Option<std::path::PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|d| d.join(name))
        .find(|p| p.is_file())
}

/// Run a command, capturing output; non-zero exit becomes [`LinkerError::ToolFailed`].
#[cfg(feature = "native")]
pub(crate) fn run_tool(cmd: &mut std::process::Command) -> Result<String, LinkerError> {
    let rendered = format!("{cmd:?}");
    let out = cmd.output()?;
    let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&out.stderr));
    if !out.status.success() {
        return Err(LinkerError::ToolFailed {
            cmd: rendered,
            status: out.status.to_string(),
            output: text,
        });
    }
    Ok(text)
}

#[cfg(test)]
mod tests;
