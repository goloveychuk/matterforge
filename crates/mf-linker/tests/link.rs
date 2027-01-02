//! End-to-end `link_firmware` tests against a synthetic SDK whose `ld` is the `rust-lld`
//! shipped with the Rust toolchain (GNU flavor, RISC-V capable). Skipped if `rust-lld` is absent.
#![cfg(feature = "native")]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use mf_linker::*;
use object::{Object, ObjectSection, ObjectSymbol};
use serde_json::{json, Value};

fn scratch(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("mf-linker")
        .join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn rust_lld() -> Option<PathBuf> {
    let sysroot = Command::new(std::env::var("RUSTC").unwrap_or_else(|_| "rustc".into()))
        .args(["--print", "sysroot"])
        .output()
        .ok()?;
    let sysroot = PathBuf::from(String::from_utf8(sysroot.stdout).ok()?.trim());
    let rustlib = sysroot.join("lib/rustlib");
    std::fs::read_dir(rustlib)
        .ok()?
        .flatten()
        .map(|e| e.path().join("bin/rust-lld"))
        .find(|p| p.is_file())
}

/// What scripts/package-sdk.sh writes.
fn manifest() -> Value {
    json!({
        "schema": 1,
        "sdk": "esp32c6-wifi",
        "chip": "esp32c6",
        "radio": "wifi",
        "idf_version": "v5.5.3",
        "esp_matter_version": "1.6.1",
        "mquickjs_bc_version": 1,
        "stdlib_fingerprint": mf_bundle::MF_STDLIB_FINGERPRINT_HEX.trim(),
        "ota_slot_bytes": 0x1E0000,
        "link_rsp": "link.rsp",
        "manifest_placeholder": "manifest/device_manifest.o",
        "ld_rel_path": "bin/riscv32-esp-elf-ld",
        "flash": {
            "settings": { "flash_mode": "dio", "flash_size": "4MB", "flash_freq": "80m" },
            "files": {
                "bootloader.bin": "0x0",
                "partition-table.bin": "0x8000",
                "ota_data_initial.bin": "0x16000",
                "firmware.bin": "0x20000"
            }
        },
        "vm": { "arena_bytes": 32768, "bytecode_max_bytes": 40960 },
        "limits": { "max_device_endpoints": 14 },
        "features": ["light_link"]
    })
}

fn parse(manifest: &Value) -> SdkManifest {
    SdkManifest::parse(&manifest.to_string()).unwrap()
}

/// Fake SDK: `bin/riscv32-esp-elf-ld` forwards to `rust-lld -flavor gnu`; `link.rsp` resolves the
/// `wrap_*` constructors with `--defsym` instead of real archives.
fn make_sdk(dir: &Path, lld: &Path) {
    std::fs::create_dir_all(dir.join("bin")).unwrap();
    let ld = dir.join("bin/riscv32-esp-elf-ld");
    let script = format!("#!/bin/sh\nexec '{}' -flavor gnu \"$@\"\n", lld.display());
    std::fs::write(&ld, script).unwrap();
    std::fs::set_permissions(&ld, std::fs::Permissions::from_mode(0o755)).unwrap();
    // Place the manifest in the ESP32-C6 flash-mapped DROM window so espflash accepts the image.
    let mut rsp = String::from(
        "-m\nelf32lriscv\n--gc-sections\n-e\n0\n-u\ng_device_clusters\n-u\ng_device_cluster_count\n--section-start=.rodata=0x42800020\n",
    );
    for (i, c) in CLUSTERS.iter().enumerate() {
        rsp.push_str(&format!(
            "--defsym={}={:#x}\n",
            c.symbol,
            0x4200_1000 + i * 0x10
        ));
    }
    rsp.push_str("manifest/device_manifest.o\n");
    std::fs::write(dir.join("link.rsp"), rsp).unwrap();
    std::fs::write(dir.join(SDK_MANIFEST_FILE), manifest().to_string()).unwrap();
}

fn check_linked(elf: &Path, ids: &[u32]) {
    let data = std::fs::read(elf).unwrap();
    let f = object::File::parse(&*data).unwrap();
    let read_at = |addr: u64, len: usize| -> Vec<u8> {
        for s in f.sections() {
            if s.size() > 0 && addr >= s.address() && addr + len as u64 <= s.address() + s.size() {
                let d = s.data().unwrap();
                let o = (addr - s.address()) as usize;
                return d[o..o + len].to_vec();
            }
        }
        panic!("address {addr:#x} not mapped");
    };
    let u32_at = |addr: u64| u32::from_le_bytes(read_at(addr, 4).try_into().unwrap());
    let count_addr = f.symbol_by_name(SYM_COUNT).unwrap().address();
    assert_eq!(u32_at(count_addr) as usize, ids.len());
    let base = f.symbol_by_name(SYM_CLUSTERS).unwrap().address();
    for (i, id) in ids.iter().enumerate() {
        let e = base + (i * ENTRY_SIZE) as u64;
        assert_eq!(u32_at(e), *id);
        let def = cluster_by_id(*id).unwrap();
        // name -> NUL-terminated slug
        let name_ptr = u32_at(e + 4) as u64;
        let raw = read_at(name_ptr, def.slug.len() + 1);
        assert_eq!(&raw[..def.slug.len()], def.slug.as_bytes());
        assert_eq!(raw[def.slug.len()], 0);
        // create_fn -> --defsym'd wrapper address
        let idx = CLUSTERS.iter().position(|c| c.id == *id).unwrap();
        assert_eq!(u32_at(e + 8), 0x4200_1000 + idx as u32 * 0x10);
    }
}

#[test]
fn links_manifest_with_real_lld_and_resolves_relocations() {
    let Some(lld) = rust_lld() else {
        eprintln!("rust-lld not found; skipping");
        return;
    };
    let dir = scratch("link");
    let sdk_dir = dir.join("sdk");
    make_sdk(&sdk_dir, &lld);
    let ids = [0x0006u32, 0x0008, 0x0300, 0x0402];
    let obj = dir.join("device_manifest.o");
    std::fs::write(&obj, emit_device_manifest(ids).unwrap()).unwrap();
    let sdk = SdkManifest::load(&sdk_dir).unwrap();
    let elf = dir.join("firmware.elf");
    let report = link_firmware(&sdk, None, &obj, &elf).unwrap();
    check_linked(&report.elf, &ids);

    let missing = Path::new("/nonexistent/ld");
    assert_ne!(sdk.ld_path(Some(missing)).unwrap(), missing);
    assert_eq!(sdk.ld_path(Some(&lld)).unwrap(), lld);

    std::fs::write(sdk_dir.join("link.rsp"), "--gc-sections\n").unwrap();
    let e = link_firmware(&sdk, None, &obj, &elf).unwrap_err();
    assert!(e.to_string().contains("no line `manifest/"), "{e}");
}

#[test]
fn an_sdk_for_other_tools_is_refused() {
    parse(&manifest()).check_toolchain().unwrap();
    for (field, value, expected) in [
        ("schema", json!(2), "schema 2"),
        (
            "stdlib_fingerprint",
            json!("0000000000000000"),
            "fingerprint",
        ),
        ("mquickjs_bc_version", json!(2), "bytecode version"),
    ] {
        let mut other = manifest();
        other[field] = value;
        let e = parse(&other).check_toolchain().unwrap_err().to_string();
        assert!(e.contains(expected), "{e}");
    }
    let mut incomplete = manifest();
    incomplete.as_object_mut().unwrap().remove("schema");
    assert!(SdkManifest::parse(&incomplete.to_string()).is_err());
}

#[test]
fn an_sdk_is_found_by_its_manifest() {
    let dir = scratch("validate");
    assert!(SdkManifest::load(&dir).is_err());
    std::fs::write(dir.join(SDK_MANIFEST_FILE), manifest().to_string()).unwrap();
    assert_eq!(SdkManifest::load(&dir).unwrap().root, dir);
    assert_eq!(
        resolve_sdk_dir(Some(&dir), "esp32c6", "thread").as_deref(),
        Some(dir.as_path())
    );
}

#[test]
fn flash_offsets_are_hex() {
    let mut json = manifest();
    json["flash"]["files"]["firmware.bin"] = json!("131072");
    let flash = parse(&json).flash;
    assert_eq!(flash.offset("ota_data_initial.bin").unwrap(), 0x16000);
    assert!(flash.offset("firmware.bin").is_err());
    assert!(flash.offset("other.bin").is_err());
}

/// Link the all-12 manifest into a C6-addressed ELF with `rust-lld` (no SDK involved).
fn linked_elf(name: &str) -> Option<Vec<u8>> {
    let lld = rust_lld()?;
    let dir = scratch(name);
    let obj = dir.join("device_manifest.o");
    std::fs::write(
        &obj,
        emit_device_manifest(CLUSTERS.iter().map(|c| c.id)).unwrap(),
    )
    .unwrap();
    let elf = dir.join("firmware.elf");
    let mut cmd = Command::new(lld);
    cmd.args([
        "-flavor",
        "gnu",
        "-m",
        "elf32lriscv",
        "-e",
        "0",
        "-u",
        "g_device_clusters",
    ])
    .arg("--section-start=.rodata=0x42800020");
    for (i, c) in CLUSTERS.iter().enumerate() {
        cmd.arg(format!(
            "--defsym={}={:#x}",
            c.symbol,
            0x4200_1000 + i * 0x10
        ));
    }
    let out = cmd.arg(&obj).arg("-o").arg(&elf).output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    Some(std::fs::read(elf).unwrap())
}

fn settings(size: &str, freq: &str) -> FlashSettings {
    FlashSettings {
        flash_mode: "dio".into(),
        flash_size: size.into(),
        flash_freq: freq.into(),
    }
}

#[test]
fn esp32c6_flash_frequency_header_byte_matches_esp_idf() {
    let Some(elf) = linked_elf("c6-freq") else {
        eprintln!("rust-lld not found; skipping");
        return;
    };
    // Header byte 3 = (size << 4) | freq. esptool.py / IDF encode C6 `80m` and `40m` as 0x0.
    for (freq, byte3) in [("40m", 0x20), ("80m", 0x20), ("20m", 0x22)] {
        let bin = elf_to_esp_bin(&elf, "esp32c6", &settings("4MB", freq)).unwrap();
        assert_eq!(bin[0], 0xE9);
        assert_eq!(bin[2], 2, "DIO");
        assert_eq!(bin[3], byte3, "esp32c6 {freq}");
        assert_eq!(u16::from_le_bytes([bin[12], bin[13]]), 0x000D, "chip id");
    }
    assert!(elf_to_esp_bin(&elf, "esp32c6", &settings("3MB", "80m")).is_err());
    assert!(elf_to_esp_bin(&elf, "esp9000", &settings("4MB", "80m")).is_err());
}

#[test]
fn esp32h2_image_header_matches_esp_idf() {
    let Some(elf) = linked_elf("h2-header") else {
        eprintln!("rust-lld not found; skipping");
        return;
    };
    // Header byte 3 = (size << 4) | freq. IDF builds H2 images with `--flash_freq 48m` (its default 64 MHz maps to
    // it), which esptool's ESP32H2ROM encodes as 0xF; 24m/16m/12m are 0x0/0x1/0x2.
    for (freq, byte3) in [("48m", 0x2F), ("24m", 0x20), ("16m", 0x21), ("12m", 0x22)] {
        let bin = elf_to_esp_bin(&elf, "esp32h2", &settings("4MB", freq)).unwrap();
        assert_eq!(bin[0], 0xE9);
        assert_eq!(bin[2], 2, "DIO");
        assert_eq!(bin[3], byte3, "esp32h2 {freq}");
        assert_eq!(u16::from_le_bytes([bin[12], bin[13]]), 0x0010, "chip id");
    }
    // No C6-style 80m aliasing on the H2: the chip has no 80 MHz flash clock
    assert!(elf_to_esp_bin(&elf, "esp32h2", &settings("4MB", "80m")).is_err());
}

#[test]
fn limits_and_features_are_enforced() {
    let sdk = parse(&manifest());
    sdk.check_limits(40960, 14).unwrap();
    let err = sdk.check_limits(40961, 1).unwrap_err().to_string();
    assert!(
        err.contains("40961 bytes") && err.contains("esp32c6-wifi SDK") && err.contains("40960"),
        "{err}"
    );
    let err = sdk.check_limits(100, 15).unwrap_err().to_string();
    assert!(
        err.contains("15 endpoints") && err.contains("esp32c6-wifi SDK") && err.contains("most 14"),
        "{err}"
    );

    sdk.check_features(&[]).unwrap();
    sdk.check_features(&["light_link"]).unwrap();
    let err = sdk
        .check_features(&["light_link", "ac_dimmer"])
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("needs ac_dimmer") && err.contains("esp32c6-wifi Core SDK"),
        "{err}"
    );
}
