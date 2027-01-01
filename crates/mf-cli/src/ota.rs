//! What `push` reads from `GET /api/status`, and `ota-info`.

use std::path::Path;

use anyhow::{bail, Context, Result};
use mf_bundle::{
    check_compat, decode_bundle, decode_envelope, detect_payload, is_matter_ota, parse_matter_ota,
    verify_bundle, verify_envelope, FirmwareStore, PayloadKind, VerifyingKey,
    MF_STDLIB_FINGERPRINT,
};
use serde_json::Value;

use crate::project::Project;

/// `GET /api/status` → JSON, or `None` (with a warning) if the device does not answer.
pub fn fetch_status(agent: &ureq::Agent, url: &str) -> Option<Value> {
    let fetched = agent
        .get(url)
        .call()
        .map_err(|e| e.to_string())
        .and_then(|mut r| {
            let status = r.status();
            let body = r.body_mut().read_to_string().map_err(|e| e.to_string())?;
            if !status.is_success() {
                return Err(format!("{status}: {}", body.trim()));
            }
            serde_json::from_str::<Value>(&body).map_err(|e| format!("invalid JSON: {e}"))
        });
    match fetched {
        Ok(v) => Some(v),
        Err(e) => {
            eprintln!("warning: GET {url} failed ({e})");
            None
        }
    }
}

fn json_u32(v: &Value) -> Option<u32> {
    if let Some(n) = v.as_u64() {
        return u32::try_from(n).ok();
    }
    let s = v.as_str()?.trim();
    match s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        Some(hex) => u32::from_str_radix(hex, 16).ok(),
        None => s.parse().ok(),
    }
}

/// Highest sequence the device has accepted (`max_ota_seq`, active and per-slot `bundle_seq`).
pub fn status_max_seq(status: &Value) -> u64 {
    let slots = status
        .get("slots")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|s| s.get("bundle_seq").and_then(Value::as_u64));
    ["max_ota_seq", "bundle_seq"]
        .iter()
        .filter_map(|k| status.get(*k).and_then(Value::as_u64))
        .chain(slots)
        .max()
        .unwrap_or(0)
}

/// ProductID for firmware envelopes: the project PID, or the `0` wildcard when the device still
/// runs with another PID and the public development key (which accepts wildcards).
pub fn envelope_product_id(status: Option<&Value>, ours: u16) -> Result<u16> {
    let Some(status) = status else {
        return Ok(ours);
    };
    match status.get("product_id").and_then(json_u32) {
        Some(pid) if pid != u32::from(ours) => {
            if status.get("dev_key").and_then(Value::as_bool) == Some(true) {
                println!(
                    "note        device ProductID {pid:#06x} != project {ours:#06x}; using the wildcard 0 \
                     (development key)"
                );
                Ok(0)
            } else {
                bail!(
                    "device ProductID {pid:#06x} != project ProductID {ours:#06x}: provision \
                     .matterforge/build/fctry.bin (0x18000) so firmware updates are accepted"
                )
            }
        }
        _ => Ok(ours),
    }
}

fn slugs(mask: u32) -> String {
    mf_linker::clusters_in_mask(mask)
        .map(|c| c.slug)
        .collect::<Vec<_>>()
        .join(", ")
}

/// What to send: `update` as a delta if the firmware of the device is in `store` and that is smaller, else all of it.
pub fn smallest(status: Option<&Value>, store: &FirmwareStore, update: &[u8]) -> Option<Vec<u8>> {
    let id = status?.get("firmware_id")?.as_str()?;
    let delta = mf_bundle::make_delta(&store.get(id)?, update).ok()?;
    (delta.len() < update.len()).then_some(delta)
}

/// A device that has just been updated takes the next one only after its trial of 30 s.
pub fn on_trial(status: Option<&Value>) -> bool {
    let state = status.and_then(|s| s.get("firmware_state"));
    state.and_then(Value::as_str) == Some("PendingVerify")
}

/// Collected verification failures; `ota-info` exits non-zero if any.
#[derive(Default)]
struct Report {
    failures: Vec<String>,
}

impl Report {
    fn signature(
        &mut self,
        indent: &str,
        result: Option<mf_bundle::Result<()>>,
        vk: Option<&VerifyingKey>,
    ) {
        match (result, vk) {
            (Some(Ok(())), Some(vk)) => println!(
                "{indent}signature     VALID (Ed25519, key {})",
                mf_bundle::verifying_key_hex(vk)
            ),
            (Some(Err(e)), _) => {
                println!("{indent}signature     INVALID ({e})");
                self.failures.push(format!("signature: {e}"));
            }
            _ => {
                println!("{indent}signature     not verified (pass --pubkey <hex> or --key <file>)")
            }
        }
    }
}

fn fp_note(fp: &[u8; 8]) -> &'static str {
    if *fp == MF_STDLIB_FINGERPRINT {
        "matches toolchain"
    } else {
        "differs from toolchain"
    }
}

fn inspect_logic(
    bytes: &[u8],
    vk: Option<&VerifyingKey>,
    indent: &str,
    report: &mut Report,
) -> Result<()> {
    let d = decode_bundle(bytes).context("decoding MTLG")?;
    let h = &d.header;
    println!(
        "{indent}format        MTLG logic bundle (header 144, abi {:#010x})",
        h.abi_version
    );
    println!("{indent}bundle_seq    {}", h.bundle_seq);
    println!(
        "{indent}fingerprint   {} ({})",
        hex::encode(h.stdlib_fingerprint),
        fp_note(&h.stdlib_fingerprint)
    );
    println!(
        "{indent}sections      {} endpoints, {} buses, {} routes, {} bytes bytecode",
        d.bundle.config.endpoints.len(),
        d.bundle.config.buses.len(),
        d.bundle.routes.routes.len(),
        d.bundle.bytecode.len()
    );
    if let Err(e) = check_compat(h, &d.bundle.bytecode) {
        println!("{indent}compat        {e}");
    }
    report.signature(indent, vk.map(|k| verify_bundle(bytes, k)), vk);
    Ok(())
}

fn inspect_envelope(
    bytes: &[u8],
    vk: Option<&VerifyingKey>,
    indent: &str,
    report: &mut Report,
) -> Result<u16> {
    let d = decode_envelope(bytes).context("decoding OTA envelope")?;
    let h = &d.header;
    let what = match h.kind {
        mf_bundle::OtaKind::Firmware => "signed firmware",
        mf_bundle::OtaKind::Combo => "signed firmware + logic",
    };
    println!(
        "{indent}format        {} ({what}, header {}, abi {:#010x})",
        h.kind.as_str(),
        h.header_len,
        h.abi_version
    );
    println!("{indent}ota_seq       {}", h.ota_seq);
    println!(
        "{indent}chip          {} ({:#06x})",
        mf_bundle::chip_name_for_id(h.chip_id).unwrap_or("unknown"),
        h.chip_id
    );
    println!("{indent}product_id    {:#06x}", h.product_id);
    let image_chip = d
        .firmware
        .get(12..14)
        .map(|b| u16::from_le_bytes([b[0], b[1]]));
    let image_note = match image_chip {
        Some(id) if id == h.chip_id => "chip id matches".to_string(),
        Some(id) => {
            report.failures.push(format!(
                "firmware image chip id {id:#06x} != header {:#06x}",
                h.chip_id
            ));
            format!("image chip id {id:#06x} MISMATCH")
        }
        None => "truncated image header".into(),
    };
    println!(
        "{indent}firmware      {} bytes (ESP app image 0xE9, {image_note})",
        h.fw_len
    );
    println!(
        "{indent}fw_stdlib_fp  {} ({})",
        hex::encode(h.fw_stdlib_fp),
        fp_note(&h.fw_stdlib_fp)
    );
    println!(
        "{indent}clusters      {:#05x}: {}",
        h.fw_cluster_mask,
        slugs(h.fw_cluster_mask)
    );
    report.signature(indent, vk.map(|k| verify_envelope(bytes, k)), vk);
    if !d.logic.is_empty() {
        println!("{indent}logic         {} bytes embedded:", h.logic_len);
        inspect_logic(&d.logic, vk, &format!("{indent}  "), report)?;
    }
    Ok(h.product_id)
}

/// `matterforge ota-info <file>`.
pub fn ota_info(path: &Path, pubkey: Option<&str>, key: Option<&Path>) -> Result<()> {
    let bytes = std::fs::read(path).with_context(|| path.display().to_string())?;
    let vk = match (pubkey, key) {
        (Some(hexkey), _) => Some(mf_bundle::parse_verifying_key(hexkey)?),
        (None, Some(k)) => Some(mf_bundle::load_signing_key(k)?.verifying_key()),
        (None, None) => Project::discover_key_near(path).map(|k| k.verifying_key()),
    };
    let mut report = Report::default();
    println!("file          {} ({} bytes)", path.display(), bytes.len());

    let (payload, matter_pid) = if is_matter_ota(&bytes) {
        let f = parse_matter_ota(&bytes).context("parsing Matter OTA image")?;
        let h = &f.header;
        println!(
            "format        CSA Matter OTA image (0x1BEEF11E, header TLV {} bytes)",
            f.header_size
        );
        println!("vendor_id     {:#06x}", h.vendor_id);
        println!("product_id    {:#06x}", h.product_id);
        println!(
            "sw_version    {} (\"{}\")",
            h.software_version, h.software_version_string
        );
        if let Some(v) = h.min_applicable_version {
            println!("min_version   {v}");
        }
        if let Some(v) = h.max_applicable_version {
            println!("max_version   {v}");
        }
        if let Some(url) = &h.release_notes_url {
            println!("release_notes {url}");
        }
        println!(
            "digest        sha256 {} (VALID, {} payload bytes)",
            hex::encode(&h.image_digest),
            h.payload_size
        );
        println!("payload:");
        (f.payload, Some((h.product_id, h.software_version)))
    } else {
        (bytes, None)
    };
    let indent = if matter_pid.is_some() { "  " } else { "" };
    match detect_payload(&payload) {
        Some(PayloadKind::Logic) => inspect_logic(&payload, vk.as_ref(), indent, &mut report)?,
        Some(PayloadKind::Firmware | PayloadKind::Combo) => {
            let pid = inspect_envelope(&payload, vk.as_ref(), indent, &mut report)?;
            if let Some((outer, version)) = matter_pid {
                let inner = decode_envelope(&payload)?.header;
                if outer != pid {
                    report.failures.push(format!(
                        "Matter ProductID {outer:#06x} != envelope product_id {pid:#06x}"
                    ));
                    println!("warning       Matter ProductID {outer:#06x} != envelope product_id {pid:#06x}");
                }
                if version != inner.ota_seq {
                    println!(
                        "warning       Matter SoftwareVersion {version} != envelope ota_seq {}",
                        inner.ota_seq
                    );
                }
            }
        }
        Some(PayloadKind::Delta) => {
            let len = payload.len();
            println!("{indent}format        MFD1 ({len} bytes, the difference to other firmware: no signature of its own)");
        }
        None => bail!(
            "{}: not a Matter .ota, MFFW, MFOT, MFD1 or MTLG file (magic {:02x?})",
            path.display(),
            &payload[..payload.len().min(4)]
        ),
    }
    if !report.failures.is_empty() {
        bail!("verification failed: {}", report.failures.join("; "));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_core_firmware_status_fields() {
        let st = serde_json::json!({
            "max_ota_seq": 50,
            "bundle_seq": 40,
            "slots": [{ "bundle_seq": 60 }, { "bundle_seq": 7 }],
            "product_id": 0x8001,
            "dev_key": true,
            "firmware_state": "PendingVerify",
        });
        assert_eq!(status_max_seq(&st), 60);
        assert!(on_trial(Some(&st)) && !on_trial(None));
        assert_eq!(envelope_product_id(Some(&st), 0x8001).unwrap(), 0x8001);
        assert_eq!(envelope_product_id(Some(&st), 0x9000).unwrap(), 0);
        let prod = serde_json::json!({ "product_id": 0x8001, "dev_key": false });
        assert!(envelope_product_id(Some(&prod), 0x9000).is_err());
        assert_eq!(envelope_product_id(None, 0x9000).unwrap(), 0x9000);
    }
}
