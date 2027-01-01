//! MatterForge in the browser (`wasm32-unknown-unknown` + `wasm-bindgen`).
//!
//! The same Rust code as the `matterforge` CLI — swc TS→ES5 downleveling and the `mf-js` device
//! codegen, `logic.lbc` / `MFFW` / `MFOT` signing, CSA Matter `.ota` wrapping, the
//! `device_manifest.o` emitter, ESP app-image generation and the NVS v2 `fctry.bin` writer — so
//! the browser produces byte-identical artifacts. No OS RNG is needed: key generation takes 32
//! bytes from `crypto.getRandomValues()`.
//!
//! Build: `cargo build --target wasm32-unknown-unknown --release -p mf-wasm`, then
//! `wasm-bindgen --target web --out-dir crates/mf-wasm/pkg target/wasm32-unknown-unknown/release/mf_wasm.wasm`.

pub mod core;

use wasm_bindgen::prelude::*;

fn js_err(e: String) -> JsValue {
    JsError::new(&e).into()
}

/// A JSON string (`'[6, "on_off"]'`) or a JS array / `Uint32Array` of cluster ids.
fn cluster_ids(clusters: &JsValue) -> Result<Vec<u32>, JsValue> {
    if let Some(json) = clusters.as_string() {
        return core::parse_clusters(&json).map_err(js_err);
    }
    js_sys::Array::from(clusters)
        .iter()
        .map(|v| {
            v.as_f64()
                .filter(|n| n.fract() == 0.0 && (0.0..=u32::MAX as f64).contains(n))
                .map(|n| n as u32)
                .or_else(|| {
                    v.as_string()
                        .and_then(|s| core::parse_clusters(&format!("[{s:?}]")).ok()?.pop())
                })
                .ok_or_else(|| js_err(format!("invalid cluster entry {v:?}")))
        })
        .collect()
}

/// Version of this crate (`CARGO_PKG_VERSION`).
#[wasm_bindgen]
pub fn version() -> String {
    env!("CARGO_PKG_VERSION").to_string()
}

/// Hex `MF_STDLIB_FINGERPRINT` this toolchain targets (16 hex chars).
#[wasm_bindgen]
pub fn stdlib_fingerprint() -> String {
    core::stdlib_fingerprint()
}

/// Ed25519 keypair from 32 random bytes: `{ secretKeyHex, publicKeyHex }`.
#[wasm_bindgen]
pub fn generate_keypair(seed_32: &[u8]) -> Result<JsValue, JsValue> {
    let (secret, public) = core::generate_keypair(seed_32).map_err(js_err)?;
    let obj = js_sys::Object::new();
    js_sys::Reflect::set(&obj, &"secretKeyHex".into(), &secret.into())?;
    js_sys::Reflect::set(&obj, &"publicKeyHex".into(), &public.into())?;
    Ok(obj.into())
}

/// Deterministic Matter ProductID (`0x8001..=0xFFFE`) for a device name.
#[wasm_bindgen]
pub fn product_id_for_name(name: &str) -> u16 {
    mf_bundle::product_id_for_name(name)
}

/// DeviceBuildIR JSON + `{ path: source }` project files → strict ES5 `runtime.es5.js`.
#[wasm_bindgen]
pub fn generate_runtime_es5(ir_json: &str, device_modules_json: &str) -> Result<String, JsValue> {
    core::generate_runtime_es5(ir_json, device_modules_json).map_err(js_err)
}

/// Signed `logic.lbc` (MTLG) from the IR and mquickjs `-m32` bytecode.
#[wasm_bindgen]
pub fn pack_logic_bundle(
    ir_json: &str,
    bytecode: &[u8],
    secret_key_hex: &str,
    bundle_seq: u32,
    bc_version: u16,
) -> Result<Vec<u8>, JsValue> {
    core::pack_logic_bundle(ir_json, bytecode, secret_key_hex, bundle_seq, bc_version)
        .map_err(js_err)
}

/// Signed `MFFW` (`kind = "MFFW"`, empty `logic_lbc`) or `MFOT` (`kind = "MFOT"`) envelope.
#[allow(clippy::too_many_arguments)]
#[wasm_bindgen]
pub fn pack_ota_envelope(
    kind: &str,
    fw_bin: &[u8],
    logic_lbc: &[u8],
    secret_key_hex: &str,
    ota_seq: u32,
    chip_id: u16,
    product_id: u16,
    cluster_mask: u32,
) -> Result<Vec<u8>, JsValue> {
    core::pack_ota_envelope(
        kind,
        fw_bin,
        logic_lbc,
        secret_key_hex,
        ota_seq,
        chip_id,
        product_id,
        cluster_mask,
    )
    .map_err(js_err)
}

/// A signed `MFOT` / `MFFW` as the difference to the `firmware.bin` that the device runs (`MFD1`).
#[wasm_bindgen]
pub fn make_delta(base: &[u8], update: &[u8]) -> Result<Vec<u8>, JsValue> {
    core::make_delta(base, update).map_err(js_err)
}

/// CSA Matter `.ota` (`0x1BEEF11E`, SHA-256 digest) around a signed payload.
#[wasm_bindgen]
pub fn wrap_matter_ota(
    payload: &[u8],
    vendor_id: u16,
    product_id: u16,
    sw_ver: u32,
    sw_ver_str: &str,
) -> Result<Vec<u8>, JsValue> {
    core::wrap_matter_ota(payload, vendor_id, product_id, sw_ver, sw_ver_str).map_err(js_err)
}

/// Alias of [`wrap_matter_ota`].
#[wasm_bindgen]
pub fn pack_matter_ota(
    payload: &[u8],
    vendor_id: u16,
    product_id: u16,
    sw_ver: u32,
    sw_ver_str: &str,
) -> Result<Vec<u8>, JsValue> {
    wrap_matter_ota(payload, vendor_id, product_id, sw_ver, sw_ver_str)
}

/// ELF32 RISC-V `device_manifest.o`. `clusters_json`: JSON cluster list (ids, `"0x0006"` or slugs),
/// or a JS array / `Uint32Array` of ids.
#[wasm_bindgen]
pub fn emit_device_manifest(clusters_json: JsValue) -> Result<Vec<u8>, JsValue> {
    core::emit_device_manifest(&cluster_ids(&clusters_json)?).map_err(js_err)
}

/// `fw_cluster_mask` for a cluster list (same inputs as [`emit_device_manifest`]).
#[wasm_bindgen]
pub fn cluster_mask(clusters_json: JsValue) -> Result<u32, JsValue> {
    core::cluster_mask(&cluster_ids(&clusters_json)?).map_err(js_err)
}

/// ESP image-header chip ID (`esp32c6` → `0x000D`), for [`pack_ota_envelope`].
#[wasm_bindgen]
pub fn chip_id_for_name(chip: &str) -> Result<u16, JsValue> {
    mf_bundle::chip_id_for_name(chip).ok_or_else(|| js_err(format!("unknown chip `{chip}`")))
}

/// `firmware.elf` → ESP-IDF app image (`firmware.bin`), e.g. `("esp32c6", "4mb")`. `chip` may also
/// be a whole `sdk-manifest.json` (its chip and flash settings are used; `flash_size` optional).
#[wasm_bindgen]
pub fn elf_to_esp32_bin(
    elf_bytes: &[u8],
    chip: &str,
    flash_size: Option<String>,
) -> Result<Vec<u8>, JsValue> {
    core::elf_to_esp32_bin(elf_bytes, chip, flash_size.as_deref(), None, None).map_err(js_err)
}

/// [`elf_to_esp32_bin`] with explicit flash mode (`"dio"`) / frequency (`"80m"`), as in
/// `sdk-manifest.json`.
#[wasm_bindgen]
pub fn elf_to_esp32_bin_with(
    elf_bytes: &[u8],
    chip: &str,
    flash_size: String,
    flash_mode: Option<String>,
    flash_freq: Option<String>,
) -> Result<Vec<u8>, JsValue> {
    core::elf_to_esp32_bin(
        elf_bytes,
        chip,
        Some(&flash_size),
        flash_mode.as_deref(),
        flash_freq.as_deref(),
    )
    .map_err(js_err)
}

/// 24 KiB NVS v2 `fctry.bin` with `mf/logic_pubkey`, `mf/product_id`, optional per-device
/// Matter commissioning credentials (`mf/passcode`, `mf/discrim`) and optional Matter
/// ProductName (`mf/product_name`). `fabric`: membership of MatterForge's own fabric.
#[wasm_bindgen]
pub fn generate_fctry_nvs(
    pubkey_hex: JsValue,
    product_id: u16,
    passcode: Option<u32>,
    discriminator: Option<u16>,
    product_name: Option<String>,
    fabric: Option<Vec<u8>>,
) -> Result<Vec<u8>, JsValue> {
    let pubkey = match pubkey_hex.as_string() {
        Some(hex) => core::parse_pubkey_hex(&hex).map_err(js_err)?,
        None => js_sys::Uint8Array::new(&pubkey_hex)
            .to_vec()
            .try_into()
            .map_err(|_| js_err("public key must be 32 bytes".into()))?,
    };
    core::generate_fctry_nvs(
        &pubkey,
        product_id,
        passcode,
        discriminator,
        product_name.as_deref(),
        fabric.as_deref(),
    )
    .map_err(js_err)
}

/// The 32-byte Ed25519 public key of a 32-byte secret seed.
#[wasm_bindgen]
pub fn public_key_from_seed(seed: &[u8]) -> Result<Vec<u8>, JsValue> {
    core::public_key_from_seed(seed).map_err(js_err)
}
