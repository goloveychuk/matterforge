//! Linking on this computer.

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result};
use mf_linker::SdkManifest;

use crate::{Build, Firmware};

pub struct Linked {
    pub firmware: Firmware,
    pub sdk: SdkManifest,
    pub elf: PathBuf,
    /// The time that ld took.
    pub linking: Duration,
}

/// Links a build with the SDK in `sdk_dir`, and leaves `device_manifest.o` and `firmware.elf` in `out`. `ld`: see
/// [`mf_linker::SdkManifest::ld_path`].
pub fn link(build: &Build, sdk_dir: &Path, ld: Option<&Path>, out: &Path) -> Result<Linked> {
    let sdk = SdkManifest::load(sdk_dir)?;
    let object = out.join("device_manifest.o");
    std::fs::write(&object, build.link_object(&sdk)?)
        .with_context(|| object.display().to_string())?;
    let report = mf_linker::link_firmware(&sdk, ld, &object, &out.join("firmware.elf"))?;
    let elf = std::fs::read(&report.elf).with_context(|| report.elf.display().to_string())?;
    Ok(Linked {
        firmware: build.finish(&sdk, &elf)?,
        sdk,
        elf: report.elf,
        linking: report.duration,
    })
}
