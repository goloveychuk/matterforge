//! End-to-end `link_firmware` tests against a synthetic SDK whose `ld` is the `rust-lld`
//! shipped with the Rust toolchain (GNU flavor, RISC-V capable). Skipped if `rust-lld` is absent.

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
    std::fs::write(
        dir.join(SDK_MANIFEST_FILE),
        r#"{ "chip": "esp32c6", "flash": { "bootloader": "bootloader.bin", "flashSize": "4mb" } }"#,
    )
    .unwrap();
    let sdk = SdkManifest::load(&dir).unwrap();
    let elf = dir.join("firmware.elf");
    std::fs::write(&elf, b"\x7fELF").unwrap();
    let bin = dir.join("firmware.bin");
    elf_to_bin(&sdk, &elf, &bin, Some(&fake)).unwrap();
    assert_eq!(std::fs::read(&bin).unwrap(), b"\x7fELF");

    let logic = dir.join("logic.lbc");
    std::fs::write(&logic, b"MTLG").unwrap();
    let opts = FlashOptions {
        port: Some("/dev/ttyUSB0".into()),
        espflash: Some(fake.clone()),
        ..Default::default()
    };
    flash_device(&sdk, &elf, Some(&logic), &opts).unwrap();

    let calls = std::fs::read_to_string(&log).unwrap();
    let lines: Vec<&str> = calls.lines().collect();
    assert_eq!(lines.len(), 3, "{calls}");
    assert!(
        lines[0].starts_with("save-image --chip esp32c6 --flash-size 4mb"),
        "{}",
        lines[0]
    );
    assert!(
        lines[1].starts_with("flash --chip esp32c6 --port /dev/ttyUSB0"),
        "{}",
        lines[1]
    );
    assert!(
        lines[1].contains("--bootloader") && lines[1].ends_with("firmware.elf"),
        "{}",
        lines[1]
    );
    assert!(
        lines[2].starts_with("write-bin --chip esp32c6 --port /dev/ttyUSB0 0x3e0000"),
        "{}",
        lines[2]
    );
    assert!(lines[2].ends_with("logic.lbc"));
}
