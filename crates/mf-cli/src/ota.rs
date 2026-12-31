//! Unified OTA helpers: `push` planning from `GET /api/status`, and `ota-info`.

use std::path::Path;

use anyhow::{bail, Context, Result};
use mf_bundle::{
    check_compat, decode_bundle, decode_envelope, detect_payload, is_matter_ota, parse_matter_ota,
    verify_bundle, verify_envelope, PayloadKind, VerifyingKey, MF_STDLIB_FINGERPRINT,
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushPlan {
    pub kind: PayloadKind,
    pub reason: String,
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

/// Starter clusters linked into the running firmware: `linked_cluster_mask` (Core firmware),
/// `fw_cluster_mask`, or the ids in `linked_clusters: [{ "id": … }]`.
fn status_mask(status: &Value) -> Option<u32> {
    for key in ["linked_cluster_mask", "fw_cluster_mask"] {
        if let Some(mask) = status.get(key).and_then(json_u32) {
            return Some(mask);
        }
    }
    let ids = status
        .get("linked_clusters")?
        .as_array()?
        .iter()
        .map(|c| c.get("id").and_then(Value::as_u64).map(|id| id as u32))
        .collect::<Option<Vec<u32>>>()?;
    mf_linker::cluster_mask(ids).ok()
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

/// Send `MTLG` when the running firmware links every needed cluster with a matching stdlib and has every needed feature
/// (`features` of the status; older firmware has none), else escalate to `MFOT` (relinked firmware + logic).
///
/// Firmware without a feature accepts the bundle all the same and leaves its lights dead, so a bundle that needs one is
/// not sent to a device whose firmware is unknown.
pub fn plan_push(
    status: Option<&Value>,
    needed_mask: u32,
    needed_features: &[&str],
    force_firmware: bool,
) -> Result<PushPlan> {
    let plan = |kind, reason: String| Ok(PushPlan { kind, reason });
    if force_firmware {
        return plan(PayloadKind::Combo, "--force-firmware".into());
    }
    let Some(status) = status else {
        if !needed_features.is_empty() {
            bail!(
                "the logic needs firmware with {}, but the device did not say what its firmware has, and on older \
                 firmware its lights would stop responding. Check the address and try again, or send firmware + logic \
                 with --force-firmware",
                needed_features.join(" and ")
            );
        }
        return plan(
            PayloadKind::Logic,
            "device status unavailable, sending logic only".into(),
        );
    };
    let features = status.get("features").and_then(Value::as_array);
    let missing: Vec<&str> = needed_features
        .iter()
        .copied()
        .filter(|f| !features.is_some_and(|have| have.iter().any(|h| h == f)))
        .collect();
    if !missing.is_empty() {
        return plan(
            PayloadKind::Combo,
            format!("device firmware lacks feature(s) {}", missing.join(", ")),
        );
    }
    let ours = hex::encode(MF_STDLIB_FINGERPRINT);
    if let Some(fp) = status.get("stdlib_fingerprint").and_then(Value::as_str) {
        if !fp.trim().eq_ignore_ascii_case(&ours) {
            return plan(
                PayloadKind::Combo,
                format!("device firmware stdlib {fp} differs from this toolchain ({ours})"),
            );
        }
    }
    match status_mask(status) {
        Some(have) if needed_mask & !have != 0 => plan(
            PayloadKind::Combo,
            format!(
                "device firmware lacks cluster(s) {} (has {have:#05x}, needs {needed_mask:#05x})",
                slugs(needed_mask & !have)
            ),
        ),
        Some(have) => plan(
            PayloadKind::Logic,
            format!("device firmware links every needed cluster (has {have:#05x}, needs {needed_mask:#05x})"),
        ),
        None => plan(
            PayloadKind::Logic,
            "device does not report fw_cluster_mask, assuming its clusters match".into(),
        ),
    }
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
        None => bail!(
            "{}: not a Matter .ota, MFFW, MFOT or MTLG file (magic {:02x?})",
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

    fn status(mask: Value) -> Value {
        serde_json::json!({
            "stdlib_fingerprint": hex::encode(MF_STDLIB_FINGERPRINT),
            "fw_cluster_mask": mask,
        })
    }

    #[test]
    fn reads_core_firmware_status_fields() {
        let st = serde_json::json!({
            "linked_cluster_mask": 24,
            "max_ota_seq": 50,
            "bundle_seq": 40,
            "slots": [{ "bundle_seq": 60 }, { "bundle_seq": 7 }],
            "product_id": 0x8001,
            "dev_key": true,
        });
        assert_eq!(status_mask(&st), Some(24));
        assert_eq!(status_max_seq(&st), 60);
        assert_eq!(envelope_product_id(Some(&st), 0x8001).unwrap(), 0x8001);
        assert_eq!(envelope_product_id(Some(&st), 0x9000).unwrap(), 0);
        let prod = serde_json::json!({ "product_id": 0x8001, "dev_key": false });
        assert!(envelope_product_id(Some(&prod), 0x9000).is_err());
        let listed = serde_json::json!({ "linked_clusters": [{ "id": 6, "name": "on_off" }, { "id": 0x0402 }] });
        assert_eq!(status_mask(&listed), Some(0b1001));
    }

    #[test]
    fn push_escalates_only_when_needed() {
        let on_off_level = 0b11000;
        let p = plan_push(Some(&status(on_off_level.into())), 0b01000, &[], false).unwrap();
        assert_eq!(p.kind, PayloadKind::Logic);
        let p = plan_push(Some(&status("0x018".into())), 0b11000, &[], false).unwrap();
        assert_eq!(p.kind, PayloadKind::Logic);
        let p = plan_push(Some(&status(0b01000.into())), 0b11000, &[], false).unwrap();
        assert_eq!(p.kind, PayloadKind::Combo);
        assert!(p.reason.contains("level_control"), "{}", p.reason);
        let p = plan_push(Some(&status(0xFFF.into())), 0b1, &[], true).unwrap();
        assert_eq!(p.kind, PayloadKind::Combo);
        let p = plan_push(None, 0b1, &[], false).unwrap();
        assert_eq!(p.kind, PayloadKind::Logic);
        let p = plan_push(Some(&serde_json::json!({})), 0b1, &[], false).unwrap();
        assert_eq!(p.kind, PayloadKind::Logic);
        let p = plan_push(
            Some(
                &serde_json::json!({ "stdlib_fingerprint": "0000000000000000", "fw_cluster_mask": 0xFFF }),
            ),
            0b1,
            &[],
            false,
        )
        .unwrap();
        assert_eq!(p.kind, PayloadKind::Combo);
    }
    #[test]
    fn push_escalates_when_the_firmware_lacks_a_feature() {
        let with = |features: Value| {
            let mut st = status(0xFFF.into());
            st["features"] = features;
            st
        };
        let needed = ["light_link", "ac_dimmer"];
        let plan = |status: &Value| plan_push(Some(status), 0b1, &needed, false).unwrap();

        // Firmware from before the features does not report them at all
        let p = plan(&status(0xFFF.into()));
        assert_eq!(p.kind, PayloadKind::Combo);
        assert!(p.reason.contains("light_link, ac_dimmer"), "{}", p.reason);
        let p = plan(&with(serde_json::json!(["light_link"])));
        assert_eq!(p.kind, PayloadKind::Combo);
        assert!(p.reason.ends_with("feature(s) ac_dimmer"), "{}", p.reason);
        let p = plan(&with(serde_json::json!(["light_link", "ac_dimmer"])));
        assert_eq!(p.kind, PayloadKind::Logic);

        let err = plan_push(None, 0b1, &needed, false)
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("light_link and ac_dimmer") && err.contains("--force-firmware"),
            "{err}"
        );
        let p = plan_push(None, 0b1, &needed, true).unwrap();
        assert_eq!(p.kind, PayloadKind::Combo);
    }
}
