//! What is behind the `#[wasm_bindgen]` exports, so that it can be tested natively.

use mf_build::{Firmware, Request};
use mf_js::{DeviceBuildIR, SdkModules};
use mf_linker::SdkManifest;

pub type Result<T> = std::result::Result<T, String>;

fn err(e: impl std::fmt::Display) -> String {
    // With the causes of an anyhow error
    format!("{e:#}")
}

/// A build as it moves through its stages.
pub struct Build {
    request: Option<Request>,
    ir: DeviceBuildIR,
    build: Option<mf_build::Build>,
    sdk: Option<SdkManifest>,
    firmware: Option<Firmware>,
}

impl Build {
    pub fn new(
        ir_json: &str,
        seed: &[u8],
        sequence: u32,
        product_id: Option<u16>,
        passcode: u32,
        discriminator: u16,
    ) -> Result<Self> {
        let ir: DeviceBuildIR = serde_json::from_str(ir_json)
            .map_err(|e| format!("invalid DeviceBuildIR JSON: {e}"))?;
        Ok(Self {
            request: Some(Request {
                ir: ir.clone(),
                key: mf_bundle::keypair_from_seed(seed).map_err(err)?,
                sequence,
                product_id,
                passcode,
                discriminator,
            }),
            ir,
            build: None,
            sdk: None,
            firmware: None,
        })
    }

    pub fn runtime(&self) -> Result<String> {
        mf_build::runtime(&self.ir, &SdkModules).map_err(err)
    }

    pub fn logic(&mut self, bytecode: Vec<u8>, version: u16) -> Result<()> {
        let request = self.request.take().ok_or("the logic is built already")?;
        self.build = Some(mf_build::Build::new(request, bytecode, version).map_err(err)?);
        Ok(())
    }

    fn built(&self) -> Result<&mf_build::Build> {
        self.build.as_ref().ok_or("the logic comes first".into())
    }

    pub fn link_object(&mut self, sdk_manifest: &str) -> Result<Vec<u8>> {
        let sdk = SdkManifest::parse(sdk_manifest).map_err(err)?;
        let object = self.built()?.link_object(&sdk).map_err(err)?;
        self.sdk = Some(sdk);
        Ok(object)
    }

    /// Returns the report, as JSON.
    pub fn finish(&mut self, elf: &[u8]) -> Result<String> {
        let sdk = self.sdk.as_ref().ok_or("linking comes first")?;
        let firmware = self.built()?.finish(sdk, elf).map_err(err)?;
        let report = serde_json::to_string(&firmware.report).map_err(err)?;
        self.firmware = Some(firmware);
        Ok(report)
    }

    /// One of the files that were built, by its name.
    pub fn file(&self, name: &str) -> Option<Vec<u8>> {
        let build = self.build.as_ref();
        let firmware = self.firmware.as_ref();
        match name {
            "logic.lbc" => build.map(|b| b.logic.clone()),
            "fctry.bin" => build.map(|b| b.fctry.clone()),
            "firmware.bin" => firmware.map(|f| f.image.clone()),
            "update.ota" => firmware.map(|f| f.matter_ota.clone()),
            _ => None,
        }
    }
}

pub fn public_key_from_seed(seed: &[u8]) -> Result<Vec<u8>> {
    let key = mf_bundle::keypair_from_seed(seed).map_err(err)?;
    Ok(key.verifying_key().to_bytes().to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SEED: [u8; 32] = [42; 32];

    fn build() -> Build {
        let ir = serde_json::json!({
            "schemaVersion": 1,
            "name": "browser-demo",
            "displayName": "Browser Demo",
            "board": "esp32c6-devkit",
            "radio": "wifi",
            "buses": [
                { "id": 1, "kind": "gpio_in", "pin": 9, "pull": "up", "debounceMs": 30, "inverted": true },
                { "id": 2, "kind": "gpio_out", "pin": 8, "inverted": false, "openDrain": false, "initialLevel": 0 }
            ],
            "endpoints": [{
                "localId": 1, "slug": "light", "name": "Light", "deviceTypeId": 256, "deviceTypeName": "OnOffLight",
                "clusters": ["on_off"], "clusterIds": [6], "outputBusId": 2
            }],
            "deviceModules": [{ "id": 1, "specifier": "@matterforge/sdk/drivers/bme280.device", "config": {} }],
            "lambdas": [{
                "handlerId": 1, "sourceId": 1, "sourceKind": "gpio_click", "param": 0,
                "env": { "light": { "__mf_ep": 1 } },
                "source": "(ctx, env) => { env.light.toggle(); }"
            }]
        });
        Build::new(&ir.to_string(), &SEED, 77, None, 20_202_021, 3840).unwrap()
    }

    #[test]
    fn the_runtime_has_the_drivers_of_the_sdk() {
        let es5 = build().runtime().unwrap();
        assert!(es5.contains("globalThis.__mf_init") && es5.contains("BME280 @0x"));
        assert!(!es5.contains("=>"), "arrow survived downleveling");
    }

    #[test]
    fn stages_only_work_in_order() {
        let mut build = build();
        // What scripts/package-sdk.sh writes
        let sdk = serde_json::json!({
            "schema": 1, "sdk": "esp32c6-wifi", "chip": "esp32c6", "radio": "wifi",
            "idf_version": "v5.5.3", "esp_matter_version": "1.6.1", "mquickjs_bc_version": 1,
            "stdlib_fingerprint": mf_bundle::MF_STDLIB_FINGERPRINT_HEX.trim(), "ota_slot_bytes": 0x1E0000,
            "link_rsp": "link.rsp", "manifest_placeholder": "manifest/device_manifest.o",
            "ld_rel_path": "bin/riscv32-esp-elf-ld",
            "flash": {
                "settings": { "flash_mode": "dio", "flash_size": "4MB", "flash_freq": "80m" },
                "files": { "firmware.bin": "0x20000" }
            },
            "vm": { "bytecode_max_bytes": 40960 }, "limits": { "max_device_endpoints": 14 },
            "features": []
        });
        let sdk = sdk.to_string();
        assert!(build.link_object(&sdk).is_err());
        assert!(build.file("logic.lbc").is_none());
        let mut bytecode = mf_bundle::JS_BYTECODE_MAGIC.to_le_bytes().to_vec();
        bytecode.extend_from_slice(&[1, 0, 0, 0, 0, 0, 9, 9]);
        build.logic(bytecode, 1).unwrap();
        assert!(build.finish(b"").is_err());

        let key = mf_bundle::keypair_from_seed(&SEED).unwrap().verifying_key();
        let logic = build.file("logic.lbc").unwrap();
        mf_bundle::verify_bundle(&logic, &key).unwrap();
        assert_eq!(logic[76..84], 77u64.to_le_bytes());
        assert_eq!(public_key_from_seed(&SEED).unwrap(), key.to_bytes());

        assert!(build.link_object(&sdk).unwrap().starts_with(b"\x7fELF"));
        assert!(build.finish(b"not an elf").is_err());
        assert!(build.file("firmware.bin").is_none());
    }
}
