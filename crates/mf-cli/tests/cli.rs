//! End-to-end tests of the `matterforge` binary (no hardware).

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_matterforge"))
}

fn scratch(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("mf-cli")
        .join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn ok(out: Output) -> String {
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(
        out.status.success(),
        "stdout:\n{stdout}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    stdout
}

/// What scripts/package-sdk.sh writes, with `changes`.
fn write_manifest(sdk: &Path, changes: serde_json::Value) {
    let mut manifest = serde_json::json!({
        "schema": 1, "sdk": "esp32c6-wifi", "chip": "esp32c6", "radio": "wifi",
        "idf_version": "v5.5.3", "esp_matter_version": "1.6.1", "mquickjs_bc_version": 1,
        "stdlib_fingerprint": mf_bundle::MF_STDLIB_FINGERPRINT_HEX.trim(), "ota_slot_bytes": 0x1E0000,
        "link_rsp": "link.rsp", "manifest_placeholder": "manifest/device_manifest.o",
        "ld_rel_path": "bin/riscv32-esp-elf-ld",
        "flash": {
            "settings": { "flash_mode": "dio", "flash_size": "4MB", "flash_freq": "80m" },
            "files": { "firmware.bin": "0x20000" }
        },
        "vm": { "bytecode_max_bytes": 40960 }, "limits": { "max_device_endpoints": 14 },
        "features": []
    });
    for (key, value) in changes.as_object().unwrap() {
        manifest[key] = value.clone();
    }
    std::fs::write(sdk.join("sdk-manifest.json"), manifest.to_string()).unwrap();
}

/// The `bundle_seq` of a logic.lbc.
fn sequence(lbc: &Path) -> u64 {
    let header = std::fs::read(lbc).unwrap();
    u64::from_le_bytes(header[76..84].try_into().unwrap())
}

/// The 8 bytes of data, and the entries after it, of a key in an NVS image.
fn nvs<'a>(image: &'a [u8], key: &str) -> Option<&'a [u8]> {
    let mut padded = key.as_bytes().to_vec();
    padded.resize(16, 0);
    let entries = (64..4096).step_by(32);
    let at = entries
        .map(|at| at + 8)
        .find(|at| image[*at..].starts_with(&padded))?;
    Some(&image[at + 16..])
}

fn init_project(name: &str) -> PathBuf {
    let dir = scratch(name).join("proj");
    let out = ok(bin()
        .arg("init")
        .arg(&dir)
        .arg("--name")
        .arg("demo")
        .output()
        .unwrap());
    assert!(out.contains("public key"), "{out}");
    dir
}

#[test]
fn init_keygen_and_check() {
    let dir = init_project("init");
    for f in [
        "device.ts",
        "tsconfig.json",
        ".gitignore",
        ".matterforge/signing.key",
        ".matterforge/signing.pub",
    ] {
        assert!(dir.join(f).is_file(), "{f}");
    }
    let key = std::fs::read_to_string(dir.join(".matterforge/signing.key")).unwrap();
    assert_eq!(key.trim().len(), 64);

    // keygen refuses to clobber, --force replaces.
    let out = ok(bin().current_dir(&dir).arg("keygen").output().unwrap());
    assert!(out.contains("already exists"), "{out}");
    let out = ok(bin()
        .current_dir(&dir)
        .args(["keygen", "--force"])
        .output()
        .unwrap());
    let pubkey = out
        .lines()
        .find_map(|l| l.strip_prefix("public key: "))
        .unwrap();
    assert_eq!(pubkey.len(), 64);
    assert_ne!(
        std::fs::read_to_string(dir.join(".matterforge/signing.key")).unwrap(),
        key
    );

    let out = ok(bin()
        .current_dir(&dir)
        .args(["check", "--json"])
        .output()
        .unwrap());
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["name"], "demo");
    assert_eq!(v["clusters"], serde_json::json!(["on_off"]));
    assert!(v["bytecodeBytes"].as_u64().unwrap() > 16);
    assert_eq!(
        v["stdlibFingerprint"],
        mf_bundle::MF_STDLIB_FINGERPRINT_HEX.trim()
    );
    assert!(dir.join(".matterforge/build/runtime.es5.js").is_file());

    let out = ok(bin().current_dir(&dir).arg("check").output().unwrap());
    assert!(
        out.contains("bytecode") && out.contains("on_off (0x0006)"),
        "{out}"
    );
}

#[test]
fn build_and_sign() {
    let dir = init_project("build");
    let out = ok(bin()
        .current_dir(&dir)
        .args(["build", "--no-link", "--seq", "42"])
        .output()
        .unwrap());
    assert!(out.contains("logic.lbc"), "{out}");
    let build = dir.join(".matterforge/build");
    let lbc = build.join("logic.lbc");
    let bytes = std::fs::read(&lbc).unwrap();
    assert_eq!(&bytes[..4], b"MTLG");
    assert_eq!(sequence(&lbc), 42);
    let key = mf_bundle::load_signing_key(&dir.join(".matterforge/signing.key")).unwrap();
    mf_bundle::verify_bundle(&bytes, &key.verifying_key()).unwrap();

    // fctry.bin: the verify key, the per-project Matter ProductID, the ProductName and a pairing code.
    let fctry = std::fs::read(build.join("fctry.bin")).unwrap();
    assert_eq!(fctry.len(), 0x6000);
    let pubkey = std::fs::read_to_string(dir.join(".matterforge/signing.pub")).unwrap();
    let after = |key: &str| nvs(&fctry, key).unwrap();
    assert_eq!(
        after("logic_pubkey")[8..40],
        hex::decode(pubkey.trim()).unwrap()
    );
    let pid = mf_bundle::product_id_for_name("demo");
    assert_eq!(after("product_id")[..2], pid.to_le_bytes());
    assert_eq!(&after("product_name")[8..13], b"demo\0");
    let code = std::fs::read_to_string(dir.join(".matterforge/pairing/code")).unwrap();
    let (passcode, discriminator) = code.trim().split_once(' ').unwrap();
    assert_ne!(passcode, "20202021", "the public one");
    let (passcode, discriminator): (u32, u16) =
        (passcode.parse().unwrap(), discriminator.parse().unwrap());
    assert_eq!(after("passcode")[..4], passcode.to_le_bytes());
    assert_eq!(after("discrim")[..2], discriminator.to_le_bytes());
    assert!(nvs(&fctry, "fabric").is_none());

    // The next build has the same code
    ok(bin()
        .current_dir(&dir)
        .args(["build", "--no-link", "--seq", "42", "--out", "again"])
        .output()
        .unwrap());
    let again = std::fs::read(dir.join("again/fctry.bin")).unwrap();
    assert!(again == fctry);

    assert!(
        !build.join("logic.ota").exists(),
        "logic only goes out with its firmware"
    );

    // Automatic sequence numbers are strictly monotonic.
    ok(bin()
        .current_dir(&dir)
        .args(["build", "--no-link"])
        .output()
        .unwrap());
    let s1 = sequence(&lbc);
    ok(bin()
        .current_dir(&dir)
        .args(["build", "--no-link"])
        .output()
        .unwrap());
    let s2 = sequence(&lbc);
    assert!(s2 > s1 && s1 > 42);
}

#[test]
fn build_without_key_fails_with_hint() {
    let dir = init_project("nokey");
    std::fs::remove_file(dir.join(".matterforge/signing.key")).unwrap();
    let out = bin()
        .current_dir(&dir)
        .args(["build", "--no-link"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("matterforge keygen"));
}

#[test]
fn check_reports_isolation_errors() {
    let dir = init_project("leak");
    let src = std::fs::read_to_string(dir.join("device.ts")).unwrap();
    std::fs::write(
        dir.join("device.ts"),
        src.replace(
            "button.onClick({ light }, (ctx, env) => {\n        env.light.toggle();",
            "button.onClick({}, (ctx, env) => {\n        light.toggle();",
        ),
    )
    .unwrap();
    let out = bin().current_dir(&dir).arg("check").output().unwrap();
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains("isolation check failed") && err.contains("`light`"),
        "{err}"
    );
}

fn rust_lld() -> Option<PathBuf> {
    let out = Command::new("rustc")
        .args(["--print", "sysroot"])
        .output()
        .ok()?;
    let sysroot = PathBuf::from(String::from_utf8(out.stdout).ok()?.trim());
    std::fs::read_dir(sysroot.join("lib/rustlib"))
        .ok()?
        .flatten()
        .map(|e| e.path().join("bin/rust-lld"))
        .find(|p| p.is_file())
}

#[test]
fn build_links_firmware_elf_and_bin_with_sdk() {
    let Some(lld) = rust_lld() else {
        eprintln!("rust-lld not found; skipping");
        return;
    };
    let dir = init_project("link");
    let sdk = dir.parent().unwrap().join("sdk");
    std::fs::create_dir_all(sdk.join("bin")).unwrap();
    let ld = sdk.join("bin/riscv32-esp-elf-ld");
    std::fs::write(
        &ld,
        format!("#!/bin/sh\nexec '{}' -flavor gnu \"$@\"\n", lld.display()),
    )
    .unwrap();
    std::fs::set_permissions(&ld, std::fs::Permissions::from_mode(0o755)).unwrap();
    // Stand-in for the prebuilt archives: resolve the cluster wrappers with --defsym.
    let mut rsp = String::from("-m\nelf32lriscv\n--gc-sections\n-e\n0\n-u\ng_device_clusters\n--section-start=.rodata=0x42800020\n");
    for (i, c) in mf_linker::CLUSTERS.iter().enumerate() {
        rsp.push_str(&format!(
            "--defsym={}={:#x}\n",
            c.symbol,
            0x4200_1000 + i * 4
        ));
    }
    rsp.push_str("manifest/device_manifest.o\n");
    std::fs::write(sdk.join("link.rsp"), rsp).unwrap();
    write_manifest(&sdk, serde_json::json!({}));

    let out = ok(bin()
        .current_dir(&dir)
        .arg("build")
        .arg("--sdk")
        .arg(&sdk)
        .output()
        .unwrap());
    assert!(
        out.contains("firmware.elf") && out.contains("firmware.bin"),
        "{out}"
    );
    let build = dir.join(".matterforge/build");
    assert_eq!(
        &std::fs::read(build.join("firmware.elf")).unwrap()[..4],
        b"\x7fELF"
    );
    let fw = std::fs::read(build.join("firmware.bin")).unwrap();
    assert_eq!(fw[0], 0xE9);

    // Signed OTA envelopes + the Matter .ota around the combo.
    let key = mf_bundle::load_signing_key(&dir.join(".matterforge/signing.key")).unwrap();
    let vk = key.verifying_key();
    let lbc = std::fs::read(build.join("logic.lbc")).unwrap();
    let combo = std::fs::read(build.join("combo.mfot")).unwrap();
    mf_bundle::verify_envelope(&combo, &vk).unwrap();
    let d = mf_bundle::decode_envelope(&combo).unwrap();
    assert_eq!(d.header.chip_id, 0x000D);
    assert_eq!(d.header.product_id, mf_bundle::product_id_for_name("demo"));
    assert_eq!(d.header.fw_cluster_mask, 0b1000, "on_off");
    assert_eq!(d.header.fw_stdlib_fp, mf_bundle::MF_STDLIB_FINGERPRINT);
    assert_eq!(d.firmware, fw);
    assert_eq!(d.logic, lbc);
    let update = std::fs::read(build.join("update.ota")).unwrap();
    assert!(update.ends_with(&combo));

    // A wrong-chip SDK is refused.
    write_manifest(&sdk, serde_json::json!({ "chip": "esp32h2" }));
    let out = bin()
        .current_dir(&dir)
        .arg("build")
        .arg("--sdk")
        .arg(&sdk)
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("is for the esp32h2"));
}

#[test]
fn build_rejects_a_bundle_over_the_sdk_limits_before_linking() {
    let dir = init_project("sdk-limits");
    let sdk = dir.parent().unwrap().join("sdk");
    std::fs::create_dir_all(&sdk).unwrap();
    // The limits are checked before `ld` is needed, so no toolchain is involved.
    std::fs::write(sdk.join("link.rsp"), "").unwrap();
    let build_fails_with = |changes| {
        write_manifest(&sdk, changes);
        let out = bin()
            .current_dir(&dir)
            .arg("build")
            .arg("--sdk")
            .arg(&sdk)
            .output()
            .unwrap();
        assert!(!out.status.success());
        String::from_utf8_lossy(&out.stderr).into_owned()
    };

    let err = build_fails_with(serde_json::json!({ "vm": { "bytecode_max_bytes": 64 } }));
    assert!(
        err.contains("esp32c6-wifi SDK holds at most 64 bytes")
            && err.contains("vm.bytecode_max_bytes"),
        "{err}"
    );

    let err = build_fails_with(serde_json::json!({ "limits": { "max_device_endpoints": 0 } }));
    assert!(
        err.contains("1 endpoints, but the esp32c6-wifi SDK supports at most 0")
            && err.contains("limits.max_device_endpoints"),
        "{err}"
    );
    assert!(!dir.join(".matterforge/build/firmware.elf").exists());
}

#[test]
fn a_dimmer_needs_an_sdk_with_the_firmware_features() {
    let dir = init_project("sdk-features");
    std::fs::write(
        dir.join("device.ts"),
        r#"import { boards, defineDevice } from "@matterforge/sdk";
export default defineDevice({ name: "dimmer", board: boards.esp32c6_devkit, radio: "wifi" }, (dev) => {
  dev.matter.dimmableLight({ id: "lamp", output: dev.acDimmer({ gatePin: 18, zeroCrossPin: 19 }) });
});
"#,
    )
    .unwrap();
    let sdk = dir.parent().unwrap().join("sdk");
    std::fs::create_dir_all(&sdk).unwrap();
    std::fs::write(sdk.join("link.rsp"), "").unwrap();
    write_manifest(&sdk, serde_json::json!({}));
    let out = bin()
        .current_dir(&dir)
        .arg("build")
        .arg("--sdk")
        .arg(&sdk)
        .output()
        .unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success());
    assert!(
        err.contains("needs light_link and ac_dimmer, but the esp32c6-wifi Core SDK")
            && err.contains("too old"),
        "{err}"
    );
}

#[test]
fn every_command_that_evaluates_device_ts_prints_its_warnings_once() {
    let dir = init_project("warnings");
    let source = std::fs::read_to_string(dir.join("device.ts")).unwrap();
    std::fs::write(dir.join("device.ts"), source.replace("pin: 18", "pin: 9")).unwrap();

    for args in [&["check"][..], &["build", "--no-link"]] {
        let out = Command::new(env!("CARGO_BIN_EXE_matterforge"))
            .current_dir(&dir)
            .env("MATTERFORGE_HOME", dir.parent().unwrap().join("mf-home"))
            .env_remove("MATTERFORGE_SDK")
            .args(args)
            .output()
            .unwrap();
        let err = String::from_utf8_lossy(&out.stderr).into_owned();
        ok(out);
        let warnings: Vec<_> = err.lines().filter(|l| l.contains("strapping")).collect();
        assert_eq!(warnings.len(), 1, "{args:?}: {err}");
        assert!(warnings[0].starts_with("warning: gpioIn"), "{err}");
    }
}

#[test]
fn check_accepts_the_esp32h2_board_with_its_thread_default_and_mtd() {
    let dir = init_project("h2-board");
    for (radio, expected) in [("", "thread"), (", radio: \"thread-mtd\"", "thread-mtd")] {
        std::fs::write(
            dir.join("device.ts"),
            format!(
                r#"import {{ boards, defineDevice }} from "@matterforge/sdk";
export default defineDevice({{ name: "h2", board: boards.esp32h2_devkit{radio} }}, (dev) => {{
  dev.matter.onOffLight({{ id: "light", output: dev.gpioOut({{ pin: 22 }}) }});
}});
"#
            ),
        )
        .unwrap();
        let out = ok(bin()
            .current_dir(&dir)
            .args(["check", "--json"])
            .output()
            .unwrap());
        let summary: serde_json::Value = serde_json::from_str(out.trim()).unwrap();
        assert_eq!(summary["board"], "esp32h2-devkit");
        assert_eq!(summary["radio"], expected);
    }
}

/// A typo in the directory must not leave a second fabric behind, which would have none of the devices.
#[test]
fn only_pairing_creates_a_fabric() {
    let dir = scratch("fabric").join("keys");
    let fabric = |args: &[&str]| {
        let out = bin()
            .arg("fabric")
            .args(args)
            .arg("--fabric-dir")
            .arg(&dir)
            .output()
            .unwrap();
        assert!(!out.status.success());
        String::from_utf8_lossy(&out.stderr).into_owned()
    };
    for args in [&["list"][..], &["open-pairing", "1"], &["push", "1"]] {
        let err = fabric(args);
        assert!(err.contains("there is no fabric in"), "{err}");
    }
    assert!(!dir.exists());

    let err = fabric(&["pair", "34970112333"]);
    assert!(err.contains("not a valid pairing code"), "{err}");
}
