//! Compiler-free firmware linking for MatterForge ("Model L").
//!
//! * [`emit_device_manifest`] — pure-Rust ELF32 RISC-V `device_manifest.o` emitter.
//! * [`SdkManifest`] / [`link_firmware`] — prebuilt SDK loader and `riscv32-esp-elf-ld @link.rsp` runner.
//! * [`elf_to_bin`] / [`flash_device`] / [`flash_logic`] / [`monitor`] — embedded `espflash` library
//!   (an external `espflash` CLI can be forced via [`FlashOptions::espflash`] / `$MATTERFORGE_ESPFLASH`).

mod elf;
mod flash;
mod sdk;

pub use elf::{
    emit_device_manifest, manifest_clusters, EF_RISCV_RVC, EM_RISCV, ENTRY_SIZE, R_RISCV_32,
    SEC_COUNT, SEC_MANIFEST, SEC_MANIFEST_RELA, SEC_STR, SYM_CLUSTERS, SYM_COUNT,
};
pub use flash::{
    elf_to_bin, espflash_path, flash_device, flash_logic, monitor, FlashOptions, LOGIC_A_OFFSET,
    LOGIC_B_OFFSET,
};
pub use sdk::{
    default_sdk_cache_dir, link_firmware, resolve_sdk_dir, FlashLayout, LinkReport, SdkManifest,
    MANIFEST_OBJ_PLACEHOLDER, SDK_MANIFEST_FILE,
};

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

pub fn cluster_by_slug(slug: &str) -> Option<&'static ClusterDef> {
    CLUSTERS.iter().find(|c| c.slug == slug)
}

pub fn cluster_by_id(id: u32) -> Option<&'static ClusterDef> {
    CLUSTERS.iter().find(|c| c.id == id)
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
pub(crate) fn which(name: &str) -> Option<std::path::PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|d| d.join(name))
        .find(|p| p.is_file())
}

/// Run a command, capturing output; non-zero exit becomes [`LinkerError::ToolFailed`].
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

/// Run an interactive command (progress bars, serial monitor) with inherited stdio.
pub(crate) fn run_interactive(cmd: &mut std::process::Command) -> Result<(), LinkerError> {
    let rendered = format!("{cmd:?}");
    let status = cmd.status()?;
    if !status.success() {
        return Err(LinkerError::ToolFailed {
            cmd: rendered,
            status: status.to_string(),
            output: String::new(),
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests;
