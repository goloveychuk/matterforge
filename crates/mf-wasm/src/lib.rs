//! The browser's part of `mf-build` (`wasm32-unknown-unknown` + `wasm-bindgen`): the same code as in the CLI and the
//! server. The page runs mquickjs.wasm and ld.wasm between the stages.
//!
//! Build: `crates/mf-wasm/build-pkg.sh`

pub mod core;

use wasm_bindgen::prelude::*;

fn js_err(e: String) -> JsValue {
    JsError::new(&e).into()
}

/// One build. Its stages in order: `runtime`, `logic`, `linkObject`, `finish`.
#[wasm_bindgen]
pub struct Build(core::Build);

#[wasm_bindgen]
impl Build {
    /// `seed`: the secret half of the signing key, 32 bytes. Without `product_id`, it is made from the name.
    #[wasm_bindgen(constructor)]
    pub fn new(
        ir_json: &str,
        seed: &[u8],
        sequence: u32,
        product_id: Option<u16>,
        passcode: u32,
        discriminator: u16,
    ) -> Result<Build, JsValue> {
        core::Build::new(ir_json, seed, sequence, product_id, passcode, discriminator)
            .map(Build)
            .map_err(js_err)
    }

    /// The ES5 script for mquickjs.wasm. `modules_json`: `{ "<specifier>": { "path", "source" } }`.
    pub fn runtime(&self, modules_json: &str) -> Result<String, JsValue> {
        self.0.runtime(modules_json).map_err(js_err)
    }

    /// Makes `logic.lbc` and `fctry.bin`.
    pub fn logic(&mut self, bytecode: Vec<u8>, version: u16) -> Result<(), JsValue> {
        self.0.logic(bytecode, version).map_err(js_err)
    }

    /// Checks that the device fits the SDK, and returns the `device_manifest.o` for ld.wasm.
    #[wasm_bindgen(js_name = linkObject)]
    pub fn link_object(&mut self, sdk_manifest: &str) -> Result<Vec<u8>, JsValue> {
        self.0.link_object(sdk_manifest).map_err(js_err)
    }

    /// Makes `firmware.bin` and `update.ota` of the linked ELF. Returns the report, as JSON.
    pub fn finish(&mut self, elf: &[u8]) -> Result<String, JsValue> {
        self.0.finish(elf).map_err(js_err)
    }

    pub fn file(&self, name: &str) -> Option<Vec<u8>> {
        self.0.file(name)
    }
}

/// The public half of a signing key.
#[wasm_bindgen]
pub fn public_key_from_seed(seed: &[u8]) -> Result<Vec<u8>, JsValue> {
    core::public_key_from_seed(seed).map_err(js_err)
}
