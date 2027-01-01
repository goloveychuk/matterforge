//! From the IR of a `device.ts` to what goes onto the board. The CLI, `matterforge serve` and the web IDE (as wasm) all
//! build with this, so they make the same firmware: only the hash of the ELF file in it differs, as ld sorts symbols in
//! another order, and so does unused memory in the bytecode.
//!
//! Two tools are not in here, because each place runs them in its own way: the mquickjs compiler and GNU ld. So a build
//! has stages, and the caller runs the tools in between:
//!
//! ```text
//! runtime(ir) ─ mquickjs ─▶ Build::new ─▶ Build::link_object ─ ld @link.rsp ─▶ Build::finish
//! ```

#[cfg(feature = "native")]
mod native;

use anyhow::{bail, ensure, Context, Result};
use mf_bundle::{
    MatterOtaOptions, OtaEnvelope, OtaKind, SigningKey, MF_LOGIC_PARTITION_SIZE,
    MF_STDLIB_FINGERPRINT,
};
use mf_js::{DeviceBuildIR, ModuleSource};
use mf_linker::SdkManifest;
use serde::Serialize;

#[cfg(feature = "native")]
pub use native::{link, Linked};

/// The CSA's vendor ID for tests, which the example certificates of the firmware are for.
pub const VENDOR_ID: u16 = mf_bundle::matter_ota::TEST_VENDOR_ID;
/// `ota_0` and `ota_1`, for SDKs that do not tell.
const OTA_SLOT_BYTES: u32 = 0x1E_0000;

/// The ES5 script of a device, for the mquickjs compiler.
pub fn runtime(ir: &DeviceBuildIR, modules: &dyn ModuleSource) -> Result<String> {
    Ok(mf_js::generate_runtime(ir, modules)?.es5)
}

/// What a build is made from, besides the bytecode and the SDK.
pub struct Request {
    pub ir: DeviceBuildIR,
    pub key: SigningKey,
    /// Devices only take higher ones. It is the Matter SoftwareVersion too.
    pub sequence: u32,
    /// Default: made from the name of the device.
    pub product_id: Option<u16>,
    pub passcode: u32,
    pub discriminator: u16,
}

/// A device whose logic is done, and that can be linked with an SDK.
pub struct Build {
    request: Request,
    product_id: u16,
    bytecode_len: usize,
    /// The signed `logic.lbc`.
    pub logic: Vec<u8>,
    /// The factory data: verify key, product and pairing code.
    pub fctry: Vec<u8>,
}

/// The result: what is flashed and what is sent.
pub struct Firmware {
    /// `firmware.bin`, the ESP app image.
    pub image: Vec<u8>,
    /// Firmware and logic, signed (`MFOT`): an update for MatterForge's own fabric.
    pub update: Vec<u8>,
    /// The same as a Matter OTA file, for other providers.
    pub matter_ota: Vec<u8>,
    pub report: Report,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    pub sdk: String,
    pub idf_version: String,
    pub esp_matter_version: String,
    pub product_id: u16,
    pub clusters: Vec<&'static str>,
    pub bytecode_bytes: usize,
    pub logic_bytes: usize,
    pub logic_slot_bytes: usize,
    pub elf_bytes: usize,
    pub firmware_bytes: usize,
    pub ota_slot_bytes: usize,
    #[serde(flatten)]
    pub sizes: mf_linker::ElfSizes,
}

impl Build {
    /// `bytecode`: what the 32-bit mquickjs compiler made of [`runtime`].
    pub fn new(request: Request, bytecode: Vec<u8>, bytecode_version: u16) -> Result<Self> {
        ensure!(
            bytecode.starts_with(&mf_bundle::JS_BYTECODE_MAGIC.to_le_bytes()),
            "that is not 32-bit mquickjs bytecode"
        );
        let bytecode_len = bytecode.len();
        let sequence = u64::from(request.sequence);
        let logic = mf_js::logic_bundle_for_ir(&request.ir, bytecode, sequence, bytecode_version)?
            .encode_signed(&request.key)
            .context("packing logic.lbc")?;
        ensure!(
            logic.len() <= MF_LOGIC_PARTITION_SIZE,
            "logic.lbc has {} bytes, and its slot on the board {MF_LOGIC_PARTITION_SIZE}",
            logic.len()
        );
        let product_id = request
            .product_id
            .unwrap_or_else(|| mf_bundle::product_id_for_name(&request.ir.name));
        let mut build = Self {
            request,
            product_id,
            bytecode_len,
            logic,
            fctry: Vec::new(),
        };
        build.fctry = build.fctry_with(None)?;
        Ok(build)
    }

    pub fn product_id(&self) -> u16 {
        self.product_id
    }

    /// What Home Assistant and other apps call it.
    pub fn product_name(&self) -> &str {
        self.request.ir.product_name()
    }

    /// The factory data for one board, with its membership of MatterForge's fabric.
    pub fn fctry_for(&self, fabric: &[u8]) -> Result<Vec<u8>> {
        self.fctry_with(Some(fabric))
    }

    fn fctry_with(&self, fabric: Option<&[u8]>) -> Result<Vec<u8>> {
        Ok(mf_bundle::generate_fctry_nvs_with_commissioning(
            &self.request.key.verifying_key().to_bytes(),
            self.product_id,
            Some(self.request.ir.product_name()),
            Some(self.request.passcode),
            Some(self.request.discriminator),
            fabric,
        )?)
    }

    /// Checks that the device fits the SDK, and returns the `device_manifest.o` that selects its clusters. It goes first
    /// into the link.
    pub fn link_object(&self, sdk: &SdkManifest) -> Result<Vec<u8>> {
        let ir = &self.request.ir;
        sdk.check_toolchain()?;
        let chip = chip_for_board(&ir.board)?;
        if sdk.chip != chip {
            bail!(
                "the SDK {} is for the {}, but the board is {}",
                sdk.name(),
                sdk.chip,
                ir.board
            );
        }
        let radio = if ir.radio.is_empty() {
            "wifi"
        } else {
            &ir.radio
        };
        // Before there was `thread-mtd`, `thread` was the radio of both
        if sdk.radio != radio && (radio, sdk.radio.as_str()) != ("thread", "thread-mtd") {
            bail!(
                "device.ts has radio \"{radio}\", but the SDK {} is for {}",
                sdk.name(),
                sdk.radio
            );
        }
        sdk.check_features(&ir.required_sdk_features())?;
        sdk.check_limits(self.bytecode_len, ir.endpoints.len())?;
        Ok(mf_linker::emit_device_manifest(ir.cluster_ids())?)
    }

    /// `elf`: what ld made of [`Self::link_object`] and the `link.rsp` of the same SDK.
    pub fn finish(&self, sdk: &SdkManifest, elf: &[u8]) -> Result<Firmware> {
        let Request {
            ir, key, sequence, ..
        } = &self.request;
        let image = mf_linker::elf_to_esp_bin(
            elf,
            &sdk.chip,
            &sdk.flash.flash_size,
            sdk.flash.flash_mode.as_deref(),
            sdk.flash.flash_freq.as_deref(),
        )?;
        let slot = sdk.ota_slot_bytes.unwrap_or(OTA_SLOT_BYTES) as usize;
        ensure!(
            image.len() <= slot,
            "firmware.bin has {} bytes, and its slot on the board {slot}",
            image.len()
        );
        let clusters = ir.cluster_ids();
        let update = OtaEnvelope {
            kind: OtaKind::Combo,
            ota_seq: *sequence,
            chip_id: mf_bundle::chip_id_for_name(&sdk.chip)
                .with_context(|| format!("no chip ID for {}", sdk.chip))?,
            product_id: self.product_id,
            // link_object() has refused SDKs with another one
            fw_stdlib_fp: MF_STDLIB_FINGERPRINT,
            fw_cluster_mask: mf_linker::cluster_mask(clusters.iter().copied())?,
            firmware: image.clone(),
            logic: self.logic.clone(),
        }
        .encode_signed(key)?;
        // As the device tells its version, see MfConfigurationManager in firmware/core
        let options =
            MatterOtaOptions::new(VENDOR_ID, self.product_id, *sequence, &sequence.to_string());
        let matter_ota = mf_bundle::pack_matter_ota(&update, &options)?;
        let report = Report {
            sdk: sdk.name(),
            idf_version: sdk.idf_version.clone().unwrap_or_default(),
            esp_matter_version: sdk.esp_matter_version.clone().unwrap_or_default(),
            product_id: self.product_id,
            clusters: clusters
                .iter()
                .filter_map(|id| mf_linker::cluster_by_id(*id))
                .map(|cluster| cluster.slug)
                .collect(),
            bytecode_bytes: self.bytecode_len,
            logic_bytes: self.logic.len(),
            logic_slot_bytes: MF_LOGIC_PARTITION_SIZE,
            elf_bytes: elf.len(),
            firmware_bytes: image.len(),
            ota_slot_bytes: slot,
            sizes: mf_linker::elf_sizes(elf)?,
        };
        Ok(Firmware {
            image,
            update,
            matter_ota,
            report,
        })
    }
}

/// `esp32c6-devkitc-1` → `esp32c6`.
pub fn chip_for_board(board: &str) -> Result<String> {
    let chip = board.split('-').next().unwrap_or(board).to_lowercase();
    match chip.as_str() {
        "esp32c6" | "esp32c3" | "esp32c5" | "esp32h2" | "esp32p4" | "esp32c2" | "esp32c61" => {
            Ok(chip)
        }
        "" => Ok("esp32c6".into()),
        other => bail!("board `{board}`: `{other}` is not a RISC-V ESP32"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build(board: &str, radio: &str) -> Build {
        let ir = serde_json::from_value(serde_json::json!({
            "schemaVersion": 1, "name": "lamp", "displayName": "Lamp", "board": board, "radio": radio,
            "buses": [{ "id": 1, "kind": "pwm", "pin": 8, "freqHz": 1000 }],
            "endpoints": [{
                "localId": 1, "slug": "light", "name": "Light", "deviceTypeId": 257,
                "clusters": ["on_off", "level_control"], "clusterIds": [6, 8], "outputBusId": 1
            }],
            "deviceModules": [], "lambdas": []
        }))
        .unwrap();
        let request = Request {
            ir,
            key: mf_bundle::keypair_from_seed(&[7; 32]).unwrap(),
            sequence: 42,
            product_id: None,
            passcode: 20_202_021,
            discriminator: 3840,
        };
        let mut bytecode = mf_bundle::JS_BYTECODE_MAGIC.to_le_bytes().to_vec();
        bytecode.extend([1, 0, 0, 0, 0, 0, 9, 9]);
        Build::new(request, bytecode, 1).unwrap()
    }

    fn sdk(json: serde_json::Value) -> SdkManifest {
        SdkManifest::parse(&json.to_string()).unwrap()
    }

    #[test]
    fn a_device_is_only_linked_with_an_sdk_that_it_fits() {
        let fits = serde_json::json!({
            "sdk": "esp32c6-thread-mtd", "chip": "esp32c6", "radio": "thread-mtd",
            "features": ["light_link"], "limits": { "max_device_endpoints": 1 }
        });
        let lamp = build("esp32c6-devkitc-1", "thread");
        assert!(lamp
            .link_object(&sdk(fits.clone()))
            .unwrap()
            .starts_with(b"\x7fELF"));

        let refused = |field: &str, value: serde_json::Value| {
            let mut other = fits.clone();
            other[field] = value;
            lamp.link_object(&sdk(other)).unwrap_err().to_string()
        };
        assert!(refused("chip", "esp32h2".into()).contains("esp32h2"));
        assert!(refused("radio", "wifi".into()).contains("radio"));
        let battery = build("esp32c6-devkitc-1", "thread-mtd");
        assert!(battery.link_object(&sdk(fits.clone())).is_ok());
        let mut routes = fits.clone();
        routes["radio"] = "thread".into();
        assert!(battery.link_object(&sdk(routes)).is_err());
        assert!(refused("features", serde_json::json!([])).contains("light_link"));
        let none = serde_json::json!({ "max_device_endpoints": 0 });
        assert!(refused("limits", none).contains("endpoints"));
        assert!(refused("stdlib_fingerprint", "0011223344556677".into()).contains("fingerprint"));
    }

    #[test]
    fn only_the_factory_data_of_one_board_has_its_membership() {
        let lamp = build("esp32c6-devkitc-1", "wifi");
        let fabric = |fctry: &[u8]| {
            let entries = mf_bundle::parse_nvs(fctry).unwrap();
            entries.iter().any(|e| e.key == "fabric")
        };
        assert!(!fabric(&lamp.fctry));
        assert!(fabric(&lamp.fctry_for(&[1; 300]).unwrap()));
    }
}
