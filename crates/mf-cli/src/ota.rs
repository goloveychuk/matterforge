//! `ota-info`.

use std::path::Path;

use anyhow::{bail, Context, Result};
use mf_bundle::{
    check_compat, decode_bundle, decode_envelope, detect_payload, is_matter_ota, parse_matter_ota,
    verify_bundle, verify_envelope, PayloadKind, VerifyingKey, MF_STDLIB_FINGERPRINT,
};

use crate::project::Project;

fn slugs(mask: u32) -> String {
    mf_linker::clusters_in_mask(mask)
        .map(|c| c.slug)
        .collect::<Vec<_>>()
        .join(", ")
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
