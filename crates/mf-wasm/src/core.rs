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
            "board": "esp32c6-devkitc-1",
            "radio": "wifi",
            "buses": [
                { "id": 1, "kind": "gpio_in", "pin": 9, "pull": "up", "debounceMs": 30 },
                { "id": 2, "kind": "gpio_out", "pin": 8 }
            ],
            "endpoints": [{
                "localId": 1, "slug": "light", "name": "Light", "deviceTypeId": 256,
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
        assert!(es5.contains("globalThis.__mf_init") && es5.contains("sdk/src/drivers/bme280"));
        assert!(!es5.contains("=>"), "arrow survived downleveling");
    }

    #[test]
    fn stages_only_work_in_order() {
        let mut build = build();
        let sdk = r#"{ "chip": "esp32c6", "radio": "wifi" }"#;
        assert!(build.link_object(sdk).is_err());
        assert!(build.file("logic.lbc").is_none());
        let mut bytecode = mf_bundle::JS_BYTECODE_MAGIC.to_le_bytes().to_vec();
        bytecode.extend_from_slice(&[1, 0, 0, 0, 0, 0, 9, 9]);
        build.logic(bytecode, 1).unwrap();
        assert!(build.finish(b"").is_err());

        let key = mf_bundle::keypair_from_seed(&SEED).unwrap().verifying_key();
        let logic = build.file("logic.lbc").unwrap();
        mf_bundle::verify_bundle(&logic, &key).unwrap();
        let logic = mf_bundle::decode_bundle(&logic).unwrap();
        assert_eq!(logic.header.bundle_seq, 77);
        assert_eq!(
            logic.bundle.routes.routes.len(),
            2,
            "lambda + output binding"
        );
        assert_eq!(public_key_from_seed(&SEED).unwrap(), key.to_bytes());

        assert!(build.link_object(sdk).unwrap().starts_with(b"\x7fELF"));
        assert!(build.finish(b"not an elf").is_err());
        assert!(build.file("firmware.bin").is_none());
    }
}
