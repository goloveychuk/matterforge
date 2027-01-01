//! Target-independent implementations behind the `#[wasm_bindgen]` exports (unit-tested natively).

use std::path::{Path, PathBuf};

use mf_bundle::{MatterOtaOptions, OtaEnvelope, OtaKind, MF_STDLIB_FINGERPRINT};
use mf_js::{DeviceBuildIR, MemoryModules};

pub type Result<T> = std::result::Result<T, String>;

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

pub fn stdlib_fingerprint() -> String {
    hex::encode(MF_STDLIB_FINGERPRINT)
}

/// `(secret seed hex, public key hex)` from 32 bytes of caller entropy.
pub fn generate_keypair(seed: &[u8]) -> Result<(String, String)> {
    let key = mf_bundle::keypair_from_seed(seed).map_err(err)?;
    Ok((
        mf_bundle::signing_key_to_hex(&key),
        mf_bundle::verifying_key_hex(&key.verifying_key()),
    ))
}

fn parse_ir(ir_json: &str) -> Result<DeviceBuildIR> {
    serde_json::from_str(ir_json).map_err(|e| format!("invalid DeviceBuildIR JSON: {e}"))
}

/// Deepest directory containing every module path (the project root for root-relative imports).
fn common_root(paths: &[&str]) -> PathBuf {
    let mut iter = paths.iter().filter(|p| p.starts_with('/'));
    let Some(first) = iter.next() else {
        return PathBuf::from("/");
    };
    let mut root = Path::new(first)
        .parent()
        .unwrap_or(Path::new("/"))
        .to_path_buf();
    for p in iter {
        while !Path::new(p).starts_with(&root) {
            if !root.pop() {
                return PathBuf::from("/");
            }
        }
    }
    root
}

/// `device_modules_json` is `{ "<absolute path>": "<source>", … }` (or `{ "<specifier>": { "path",
/// "source" } }`) — the project files the IR's `deviceModules[].resolvedPath` (and their relative
/// imports) point at.
pub fn generate_runtime_es5(ir_json: &str, device_modules_json: &str) -> Result<String> {
    let ir = parse_ir(ir_json)?;
    let modules = MemoryModules::from_json(device_modules_json).map_err(err)?;
    let root = common_root(&modules.paths().collect::<Vec<_>>());
    let modules = modules.with_root(root);
    Ok(mf_js::generate_runtime(&ir, &modules).map_err(err)?.es5)
}

pub fn pack_logic_bundle(
    ir_json: &str,
    bytecode: &[u8],
    secret_key_hex: &str,
    bundle_seq: u32,
    bc_version: u16,
) -> Result<Vec<u8>> {
    let ir = parse_ir(ir_json)?;
    let key = mf_bundle::parse_signing_key(secret_key_hex).map_err(err)?;
    let bundle =
        mf_js::logic_bundle_for_ir(&ir, bytecode.to_vec(), u64::from(bundle_seq), bc_version)
            .map_err(err)?;
    if bundle.bytecode.len() < 2
        || u16::from_le_bytes([bundle.bytecode[0], bundle.bytecode[1]])
            != mf_bundle::JS_BYTECODE_MAGIC
    {
        return Err(
            "bytecode must start with JS_BYTECODE_MAGIC 0xacfb (mquickjs -m32 output)".into(),
        );
    }
    bundle.encode_signed(&key).map_err(err)
}

#[allow(clippy::too_many_arguments)]
pub fn pack_ota_envelope(
    kind: &str,
    fw_bin: &[u8],
    logic_lbc: &[u8],
    secret_key_hex: &str,
    ota_seq: u32,
    chip_id: u16,
    product_id: u16,
    cluster_mask: u32,
) -> Result<Vec<u8>> {
    let kind = OtaKind::parse(kind)
        .ok_or_else(|| format!("unknown OTA envelope kind `{kind}` (expected MFFW or MFOT)"))?;
    let key = mf_bundle::parse_signing_key(secret_key_hex).map_err(err)?;
    let envelope = OtaEnvelope {
        kind,
        ota_seq,
        chip_id,
        product_id,
        fw_stdlib_fp: MF_STDLIB_FINGERPRINT,
        fw_cluster_mask: cluster_mask,
        firmware: fw_bin.to_vec(),
        logic: match kind {
            OtaKind::Firmware => Vec::new(),
            OtaKind::Combo => logic_lbc.to_vec(),
        },
    };
    if kind == OtaKind::Firmware && !logic_lbc.is_empty() {
        return Err(
            "MFFW envelopes carry no logic bundle; pass an empty logic_lbc or use MFOT".into(),
        );
    }
    envelope.encode_signed(&key).map_err(err)
}

/// `update` (a signed MFOT / MFFW) as the difference to `base`, the firmware.bin that the device runs.
pub fn make_delta(base: &[u8], update: &[u8]) -> Result<Vec<u8>> {
    mf_bundle::make_delta(base, update).map_err(err)
}

pub fn wrap_matter_ota(
    payload: &[u8],
    vendor_id: u16,
    product_id: u16,
    sw_ver: u32,
    sw_ver_str: &str,
) -> Result<Vec<u8>> {
    let opts = MatterOtaOptions::new(vendor_id, product_id, sw_ver, sw_ver_str);
    mf_bundle::pack_matter_ota(payload, &opts).map_err(err)
}

/// Cluster list as JSON: numbers (`6`), hex / decimal strings (`"0x0006"`) or slugs (`"on_off"`).
pub fn parse_clusters(clusters_json: &str) -> Result<Vec<u32>> {
    let items: Vec<serde_json::Value> = serde_json::from_str(clusters_json)
        .map_err(|e| format!("clusters must be a JSON array: {e}"))?;
    items
        .iter()
        .map(|v| match v {
            serde_json::Value::Number(n) => n
                .as_u64()
                .and_then(|n| u32::try_from(n).ok())
                .ok_or_else(|| format!("invalid cluster id {n}")),
            serde_json::Value::String(s) => {
                let s = s.trim();
                if let Some(c) = mf_linker::cluster_by_slug(s) {
                    return Ok(c.id);
                }
                match s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
                    Some(h) => u32::from_str_radix(h, 16).ok(),
                    None => s.parse().ok(),
                }
                .ok_or_else(|| format!("unknown cluster `{s}`"))
            }
            other => Err(format!("invalid cluster entry {other}")),
        })
        .collect()
}

pub fn emit_device_manifest(cluster_ids: &[u32]) -> Result<Vec<u8>> {
    mf_linker::emit_device_manifest(cluster_ids.iter().copied()).map_err(err)
}

pub fn cluster_mask(cluster_ids: &[u32]) -> Result<u32> {
    mf_linker::cluster_mask(cluster_ids.iter().copied()).map_err(err)
}

/// `chip` is a chip name (`"esp32c6"`, with `flash_size` defaulting to `"4mb"`) or a whole
/// `sdk-manifest.json` (`chip` + `flash.flashSize/flashMode/flashFreq` are used).
pub fn elf_to_esp32_bin(
    elf: &[u8],
    chip: &str,
    flash_size: Option<&str>,
    flash_mode: Option<&str>,
    flash_freq: Option<&str>,
) -> Result<Vec<u8>> {
    if chip.trim_start().starts_with('{') {
        let sdk: mf_linker::SdkManifest =
            serde_json::from_str(chip).map_err(|e| format!("invalid sdk-manifest.json: {e}"))?;
        return mf_linker::elf_to_esp_bin(
            elf,
            &sdk.chip,
            flash_size.unwrap_or(&sdk.flash.flash_size),
            flash_mode.or(sdk.flash.flash_mode.as_deref()),
            flash_freq.or(sdk.flash.flash_freq.as_deref()),
        )
        .map_err(err);
    }
    mf_linker::elf_to_esp_bin(
        elf,
        chip,
        flash_size.unwrap_or("4mb"),
        flash_mode,
        flash_freq,
    )
    .map_err(err)
}

pub fn parse_pubkey_hex(pubkey_hex: &str) -> Result<[u8; 32]> {
    let vk = mf_bundle::parse_verifying_key(pubkey_hex).map_err(err)?;
    Ok(vk.to_bytes())
}

pub fn generate_fctry_nvs(
    pubkey: &[u8; 32],
    product_id: u16,
    passcode: Option<u32>,
    discriminator: Option<u16>,
    product_name: Option<&str>,
    fabric: Option<&[u8]>,
) -> Result<Vec<u8>> {
    mf_bundle::generate_fctry_nvs_with_commissioning(
        pubkey,
        product_id,
        product_name,
        passcode,
        discriminator,
        fabric,
    )
    .map_err(err)
}

pub fn public_key_from_seed(seed: &[u8]) -> Result<Vec<u8>> {
    Ok(mf_bundle::keypair_from_seed(seed)
        .map_err(err)?
        .verifying_key()
        .to_bytes()
        .to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SEED: [u8; 32] = [42; 32];

    fn keys() -> (String, String) {
        generate_keypair(&SEED).unwrap()
    }

    fn ir_json() -> String {
        serde_json::json!({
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
            "deviceModules": [{ "id": 1, "specifier": "./blink.device", "resolvedPath": "/proj/blink.device.ts", "config": {} }],
            "lambdas": [{
                "handlerId": 1, "sourceId": 1, "sourceKind": "gpio_click", "param": 0,
                "env": { "light": { "__mf_ep": 1 } },
                "source": "(ctx, env) => { env.light.toggle(); }"
            }]
        })
        .to_string()
    }

    fn modules_json() -> String {
        serde_json::json!({
            "/proj/blink.device.ts": "import { half } from \"./lib/math\";\nexport default function main(ctx: any) { return { poll() { return half(4); } }; }\n",
            "/proj/lib/math.ts": "export const half = (n: number): number => n / 2;\n"
        })
        .to_string()
    }

    #[test]
    fn keypair_is_deterministic_from_seed() {
        let (sk, pk) = keys();
        assert_eq!(sk, hex::encode(SEED));
        assert_eq!(pk.len(), 64);
        assert!(generate_keypair(&[1; 31]).is_err());
    }

    #[test]
    fn generates_es5_runtime_from_in_memory_modules() {
        let es5 = generate_runtime_es5(&ir_json(), &modules_json()).unwrap();
        assert!(es5.contains("globalThis.__mf_init"));
        assert!(!es5.contains("=>"), "arrow survived downleveling");
        let objs = serde_json::json!({
            "./blink.device": { "path": "/proj/blink.device.ts", "source": serde_json::from_str::<serde_json::Value>(&modules_json()).unwrap()["/proj/blink.device.ts"] },
            "/proj/lib/math.ts": serde_json::from_str::<serde_json::Value>(&modules_json()).unwrap()["/proj/lib/math.ts"],
        });
        assert_eq!(
            generate_runtime_es5(&ir_json(), &objs.to_string()).unwrap(),
            es5
        );
        assert!(generate_runtime_es5(&ir_json(), "{}").is_err());
        assert!(generate_runtime_es5("{", &modules_json()).is_err());
        assert_eq!(
            common_root(&["/proj/a.ts", "/proj/lib/b.ts"]),
            PathBuf::from("/proj")
        );
    }

    #[test]
    fn packs_logic_and_ota_envelopes_that_verify() {
        let (sk, pk) = keys();
        let vk = mf_bundle::parse_verifying_key(&pk).unwrap();
        let mut bc = mf_bundle::JS_BYTECODE_MAGIC.to_le_bytes().to_vec();
        bc.extend_from_slice(&[1, 0, 0, 0, 0, 0, 9, 9]);
        let lbc = pack_logic_bundle(&ir_json(), &bc, &sk, 77, 1).unwrap();
        mf_bundle::verify_bundle(&lbc, &vk).unwrap();
        let d = mf_bundle::decode_bundle(&lbc).unwrap();
        assert_eq!(d.header.bundle_seq, 77);
        assert_eq!(d.bundle.routes.routes.len(), 2, "lambda + output binding");
        assert!(pack_logic_bundle(&ir_json(), &[0, 0], &sk, 1, 1).is_err());

        let mut fw = vec![0u8; 64];
        fw[..4].copy_from_slice(&[0xE9, 1, 2, 0x20]);
        fw[12] = 0x0D;
        let mask = cluster_mask(&parse_clusters(r#"["on_off"]"#).unwrap()).unwrap();
        assert_eq!(mask, 0b1000);
        let mfot = pack_ota_envelope("MFOT", &fw, &lbc, &sk, 78, 0x000D, 0x8123, mask).unwrap();
        mf_bundle::verify_envelope(&mfot, &vk).unwrap();
        let mffw = pack_ota_envelope("mffw", &fw, &[], &sk, 79, 0x000D, 0x8123, mask).unwrap();
        assert_eq!(&mffw[..4], b"MFFW");
        assert!(pack_ota_envelope("MFFW", &fw, &lbc, &sk, 1, 13, 1, 0).is_err());
        assert!(pack_ota_envelope("zip", &fw, &lbc, &sk, 1, 13, 1, 0).is_err());

        let ota = wrap_matter_ota(&mfot, 0xFFF1, 0x8123, 78, "MFOT-78").unwrap();
        assert_eq!(mf_bundle::parse_matter_ota(&ota).unwrap().payload, mfot);
    }

    #[test]
    fn manifest_fctry_and_cluster_parsing() {
        let ids = parse_clusters(r#"[6, "0x0402", "relative_humidity_measurement"]"#).unwrap();
        assert_eq!(ids, [0x0006, 0x0402, 0x0405]);
        let obj = emit_device_manifest(&ids).unwrap();
        assert_eq!(&obj[..4], b"\x7fELF");
        assert_eq!(obj, mf_linker::emit_device_manifest(ids).unwrap());
        assert!(parse_clusters(r#"["warp_drive"]"#).is_err());
        assert!(emit_device_manifest(&[0x1234]).is_err());
        let (_, pk) = keys();
        let pubkey = parse_pubkey_hex(&pk).unwrap();
        assert_eq!(public_key_from_seed(&SEED).unwrap(), pubkey);
        let fctry = generate_fctry_nvs(&pubkey, 0x8123, None, None, None, None).unwrap();
        assert_eq!(fctry.len(), 0x6000);
        assert_eq!(mf_bundle::parse_nvs(&fctry).unwrap().len(), 2);
        let named =
            generate_fctry_nvs(&pubkey, 0x8123, None, None, Some("Smart Plug"), None).unwrap();
        assert_eq!(mf_bundle::parse_nvs(&named).unwrap().len(), 3);
        assert!(parse_pubkey_hex("abcd").is_err());
        assert!(
            elf_to_esp32_bin(b"not an elf", r#"{ "chip": "esp32c6" }"#, None, None, None).is_err()
        );
        assert!(elf_to_esp32_bin(b"", r#"{ "chip": "#, None, None, None).is_err());
    }
}
