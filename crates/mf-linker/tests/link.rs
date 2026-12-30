//! End-to-end `link_firmware` tests against a synthetic SDK whose `ld` is the `rust-lld`
//! shipped with the Rust toolchain (GNU flavor, RISC-V capable). Skipped if `rust-lld` is absent.
#![cfg(feature = "native")]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use mf_linker::*;
use object::{Object, ObjectSection, ObjectSymbol};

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

fn write_exec(path: &Path, body: &str) {
    std::fs::write(path, body).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// Fake SDK: `bin/riscv32-esp-elf-ld` forwards to `rust-lld -flavor gnu`; `link.rsp` resolves the
/// `wrap_*` constructors with `--defsym` instead of real archives.
fn make_sdk(dir: &Path, lld: &Path, placeholder: bool) {
    std::fs::create_dir_all(dir.join("bin")).unwrap();
    write_exec(
        &dir.join("bin/riscv32-esp-elf-ld"),
        &format!("#!/bin/sh\nexec '{}' -flavor gnu \"$@\"\n", lld.display()),
    );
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
    if placeholder {
        rsp.push_str(MANIFEST_OBJ_PLACEHOLDER);
        rsp.push('\n');
    }
    std::fs::write(dir.join("link.rsp"), rsp).unwrap();
    std::fs::write(
        dir.join(SDK_MANIFEST_FILE),
        format!(
            r#"{{ "schemaVersion": 1, "chip": "esp32c6", "radio": "wifi", "ld": "bin/riscv32-esp-elf-ld",
                 "linkRsp": "link.rsp", "stdlibFingerprint": "{}", "mquickjsBcVersion": 1,
                 "flash": {{ "flashSize": "4mb", "bootloader": "bootloader.bin" }} }}"#,
            mf_bundle::MF_STDLIB_FINGERPRINT_HEX.trim()
        ),
    )
    .unwrap();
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
    for placeholder in [false, true] {
        let dir = scratch(&format!("link-{placeholder}"));
        let sdk = dir.join("sdk");
        make_sdk(&sdk, &lld, placeholder);
        let ids = [0x0006u32, 0x0008, 0x0300, 0x0402];
        let obj = dir.join("build/device_manifest.o");
        std::fs::create_dir_all(obj.parent().unwrap()).unwrap();
        std::fs::write(&obj, emit_device_manifest(ids).unwrap()).unwrap();
        let report = link_firmware(&sdk, &obj, &dir.join("build/firmware.elf")).unwrap();
        assert!(report.elf_size > 0);
        check_linked(&report.elf, &ids);

        // Embedded espflash library: ELF -> ESP-IDF app image.
        let manifest = SdkManifest::load(&sdk).unwrap();
        let bin = dir.join("build/firmware.bin");
        elf_to_bin(&manifest, &report.elf, &bin, None).unwrap();
        let image = std::fs::read(&bin).unwrap();
        assert_eq!(image[0], 0xE9, "ESP image magic");
        assert!(image.len() > 24);
    }
}

#[test]
fn sdk_manifest_validation() {
    let dir = scratch("validate");
    std::fs::write(dir.join("link.rsp"), "").unwrap();
    std::fs::write(
        dir.join(SDK_MANIFEST_FILE),
        r#"{ "chip": "esp32c6", "radio": "thread", "stdlib_fingerprint": "0000000000000000" }"#,
    )
    .unwrap();
    let m = SdkManifest::load(&dir).unwrap();
    assert_eq!(m.radio, "thread");
    assert_eq!(m.flash.app_offset, 0x20000);
    let err = m.validate().unwrap_err().to_string();
    assert!(err.contains("fingerprint"), "{err}");
    assert_eq!(
        resolve_sdk_dir(Some(&dir), "esp32c6", "thread").as_deref(),
        Some(dir.as_path())
    );
    assert!(SdkManifest::load(&dir.join("missing")).is_err());
}

#[test]
fn elf_to_bin_and_flash_invoke_espflash_cli() {
    let dir = scratch("espflash");
    let log = dir.join("calls.log");
    let fake = dir.join("espflash");
    // Fake espflash: records argv; `save-image ... <elf> <bin>` copies elf to bin.
    write_exec(
        &fake,
        &format!(
            "#!/bin/sh\necho \"$@\" >> '{}'\nif [ \"$1\" = save-image ]; then\n  for a; do prev=\"$last\"; last=\"$a\"; done\n  cp \"$prev\" \"$last\"\nfi\n",
            log.display()
        ),
    );
    std::fs::write(dir.join("link.rsp"), "").unwrap();
    std::fs::write(dir.join("bootloader.bin"), b"bl").unwrap();
    std::fs::write(dir.join("partition-table.bin"), b"pt").unwrap();
    std::fs::write(dir.join("ota_data_initial.bin"), b"od").unwrap();
    // The layout scripts/package-sdk.sh writes
    std::fs::write(
        dir.join(SDK_MANIFEST_FILE),
        r#"{ "chip": "esp32c6", "flash": {
             "settings": { "flash_mode": "dio", "flash_size": "4MB", "flash_freq": "80m" },
             "files": { "bootloader.bin": "0x0", "partition-table.bin": "0x8000",
                        "ota_data_initial.bin": "0x16000", "firmware.bin": "0x20000" } } }"#,
    )
    .unwrap();
    let sdk = SdkManifest::load(&dir).unwrap();
    assert_eq!(sdk.flash.bootloader.as_deref(), Some("bootloader.bin"));
    assert_eq!(
        sdk.flash.partition_table.as_deref(),
        Some("partition-table.bin")
    );
    assert_eq!(sdk.flash.partition_table_offset, 0x8000);
    assert_eq!(sdk.flash.ota_data_offset, Some(0x16000));
    assert_eq!(sdk.flash.app_offset, 0x20000);
    assert_eq!(sdk.flash.flash_mode.as_deref(), Some("dio"));
    assert_eq!(sdk.flash.flash_freq.as_deref(), Some("80m"));
    let elf = dir.join("firmware.elf");
    std::fs::write(&elf, b"\x7fELF").unwrap();
    let bin = dir.join("firmware.bin");
    elf_to_bin(&sdk, &elf, &bin, Some(&fake)).unwrap();
    assert_eq!(std::fs::read(&bin).unwrap(), b"\x7fELF");

    let logic = dir.join("logic.lbc");
    std::fs::write(&logic, b"MTLG").unwrap();
    let fctry = dir.join("fctry.bin");
    std::fs::write(&fctry, b"NVS").unwrap();
    let opts = FlashOptions {
        port: Some("/dev/ttyUSB0".into()),
        espflash: Some(fake.clone()),
        erase_nvs: true,
        ..Default::default()
    };
    flash_device(&sdk, &elf, Some(&logic), Some(&fctry), &opts).unwrap();

    let calls = std::fs::read_to_string(&log).unwrap();
    let lines: Vec<&str> = calls.lines().collect();
    assert_eq!(lines.len(), 6, "{calls}");
    assert!(
        lines[0].starts_with(
            "save-image --chip esp32c6 --flash-size 4MB --flash-mode dio --flash-freq 80m"
        ),
        "{}",
        lines[0]
    );
    assert!(
        lines[1].starts_with("flash --chip esp32c6 --port /dev/ttyUSB0"),
        "{}",
        lines[1]
    );
    assert!(
        lines[1].contains("--bootloader")
            && lines[1].contains("--partition-table")
            && lines[1].ends_with("firmware.elf"),
        "{}",
        lines[1]
    );
    assert_eq!(
        lines[2], "erase-region --chip esp32c6 --port /dev/ttyUSB0 0x9000 0xd000",
        "factory reset"
    );
    let writes = [
        ("0x16000", "ota_data_initial.bin"),
        ("0x18000", "fctry.bin"),
        ("0x3e0000", "logic.lbc"),
    ];
    for (line, (offset, file)) in lines[3..].iter().zip(writes) {
        assert!(
            line.starts_with(&format!(
                "write-bin --chip esp32c6 --port /dev/ttyUSB0 {offset}"
            )) && line.ends_with(file),
            "{line}"
        );
    }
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

#[test]
fn esp32c6_flash_frequency_header_byte_matches_esp_idf() {
    let Some(elf) = linked_elf("c6-freq") else {
        eprintln!("rust-lld not found; skipping");
        return;
    };
    // Header byte 3 = (size << 4) | freq. esptool.py / IDF encode C6 `80m` and `40m` as 0x0.
    for (freq, byte3) in [
        (None, 0x20),
        (Some("40m"), 0x20),
        (Some("80m"), 0x20),
        (Some("20m"), 0x22),
    ] {
        let bin = elf_to_esp_bin(&elf, "esp32c6", "4mb", Some("dio"), freq).unwrap();
        assert_eq!(bin[0], 0xE9);
        assert_eq!(bin[2], 2, "DIO");
        assert_eq!(bin[3], byte3, "esp32c6 {freq:?}");
        assert_eq!(u16::from_le_bytes([bin[12], bin[13]]), 0x000D, "chip id");
    }
    let bin = elf_to_esp_bin(&elf, "esp32c6", "8mb", None, Some("80MHz")).unwrap();
    assert_eq!(bin[3], 0x30);
    // Other chips keep espflash's (= esptool's) 80 MHz encoding.
    let bin = elf_to_esp_bin(&elf, "esp32c3", "4mb", None, Some("80m")).unwrap();
    assert_eq!(bin[3], 0x2f);
    assert!(elf_to_esp_bin(&elf, "esp32c6", "3mb", None, None).is_err());
    assert!(elf_to_esp_bin(&elf, "esp9000", "4mb", None, None).is_err());
}

#[test]
fn esp32h2_image_header_matches_esp_idf() {
    let Some(elf) = linked_elf("h2-header") else {
        eprintln!("rust-lld not found; skipping");
        return;
    };
    // Header byte 3 = (size << 4) | freq. IDF builds H2 images with `--flash_freq 48m` (its default 64 MHz maps to
    // it), which esptool's ESP32H2ROM encodes as 0xF; 24m/16m/12m are 0x0/0x1/0x2.
    for (freq, byte3) in [
        (Some("48m"), 0x2F),
        (Some("24m"), 0x20),
        (Some("16m"), 0x21),
        (Some("12m"), 0x22),
    ] {
        let bin = elf_to_esp_bin(&elf, "esp32h2", "4mb", Some("dio"), freq).unwrap();
        assert_eq!(bin[0], 0xE9);
        assert_eq!(bin[2], 2, "DIO");
        assert_eq!(bin[3], byte3, "esp32h2 {freq:?}");
        assert_eq!(u16::from_le_bytes([bin[12], bin[13]]), 0x0010, "chip id");
    }
    // No C6-style 80m aliasing on the H2: the chip has no 80 MHz flash clock
    assert!(elf_to_esp_bin(&elf, "esp32h2", "4mb", None, Some("80m")).is_err());
}

#[test]
fn pure_image_matches_sdk_elf_to_bin() {
    let Some(elf) = linked_elf("pure-vs-sdk") else {
        eprintln!("rust-lld not found; skipping");
        return;
    };
    let dir = scratch("pure-vs-sdk-sdk");
    std::fs::write(
        dir.join(SDK_MANIFEST_FILE),
        r#"{ "chip": "esp32c6", "flash": { "flashSize": "4mb", "flashMode": "dio", "flashFreq": "80m" } }"#,
    )
    .unwrap();
    let sdk = SdkManifest::load(&dir).unwrap();
    let elf_path = dir.join("firmware.elf");
    std::fs::write(&elf_path, &elf).unwrap();
    let bin = dir.join("firmware.bin");
    elf_to_bin(&sdk, &elf_path, &bin, None).unwrap();
    assert_eq!(
        std::fs::read(&bin).unwrap(),
        elf_to_esp_bin(&elf, "esp32c6", "4mb", Some("dio"), Some("80m")).unwrap()
    );
}

#[test]
fn sdk_manifest_limits_are_optional_and_enforced() {
    let dir = scratch("limits-manifest");
    let load = |json: &str| {
        std::fs::write(dir.join(SDK_MANIFEST_FILE), json).unwrap();
        SdkManifest::load(&dir).unwrap()
    };

    // Older manifests have neither key: nothing is limited.
    let old = load(r#"{ "chip": "esp32c6", "radio": "wifi" }"#);
    assert_eq!(old.vm, Default::default());
    assert_eq!(old.limits, Default::default());
    old.check_limits(usize::MAX, usize::MAX).unwrap();

    // The snake_case keys package-sdk.sh writes (H2 values).
    let h2 = load(
        r#"{ "sdk": "esp32h2-thread-mtd", "chip": "esp32h2", "radio": "thread-mtd",
             "vm": { "arena_bytes": 24576, "bytecode_max_bytes": 40960, "bytecode_storage": "heap" },
             "limits": { "max_device_endpoints": 6 } }"#,
    );
    assert_eq!(h2.vm.arena_bytes, Some(24576));
    assert_eq!(h2.vm.bytecode_max_bytes, Some(40960));
    assert_eq!(h2.vm.bytecode_storage.as_deref(), Some("heap"));
    assert_eq!(h2.limits.max_device_endpoints, Some(6));
    h2.check_limits(40960, 6).unwrap();

    let err = h2.check_limits(40961, 1).unwrap_err().to_string();
    assert!(
        err.contains("40961 bytes")
            && err.contains("esp32h2-thread-mtd SDK")
            && err.contains("40960 bytes"),
        "{err}"
    );
    let err = h2.check_limits(100, 7).unwrap_err().to_string();
    assert!(
        err.contains("7 endpoints")
            && err.contains("esp32h2-thread-mtd SDK")
            && err.contains("at most 6"),
        "{err}"
    );

    // Features: unlike a limit, a missing `features` key means the firmware has none of them.
    old.check_features(&[]).unwrap();
    let err = old
        .check_features(&["light_link", "ac_dimmer"])
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("needs light_link and ac_dimmer")
            && err.contains("esp32c6-wifi Core SDK")
            && err.contains("too old")
            && err.contains("updated, or rebuilt"),
        "{err}"
    );
    let new = load(r#"{ "chip": "esp32c6", "features": ["light_link", "other"] }"#);
    new.check_features(&["light_link"]).unwrap();
    assert!(new.check_features(&["light_link", "ac_dimmer"]).is_err());
}
