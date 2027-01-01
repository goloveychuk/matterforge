//! End-to-end tests of the `matterforge` binary (embedded SDK, no hardware).

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn bin() -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_matterforge"));
    c.arg("--embedded-sdk");
    c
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
fn build_sign_and_info() {
    let dir = init_project("build");
    let out = ok(bin()
        .current_dir(&dir)
        .args(["build", "--no-link", "--seq", "42"])
        .output()
        .unwrap());
    assert!(
        out.contains("logic.lbc") && out.contains("device_manifest.o"),
        "{out}"
    );
    let build = dir.join(".matterforge/build");
    let lbc = build.join("logic.lbc");
    let bytes = std::fs::read(&lbc).unwrap();
    assert_eq!(&bytes[..4], b"MTLG");
    let decoded = mf_bundle::decode_bundle(&bytes).unwrap();
    assert_eq!(decoded.header.bundle_seq, 42);
    let obj = std::fs::read(build.join("device_manifest.o")).unwrap();
    assert_eq!(&obj[..4], b"\x7fELF");

    // fctry.bin: NVS v2 with the verify key, the per-project Matter ProductID, the ProductName and a pairing code.
    let fctry = std::fs::read(build.join("fctry.bin")).unwrap();
    assert_eq!(fctry.len(), 0x6000);
    let entries = mf_bundle::parse_nvs(&fctry).unwrap();
    let pubkey = std::fs::read_to_string(dir.join(".matterforge/signing.pub")).unwrap();
    let pid = mf_bundle::product_id_for_name("demo");
    assert_eq!(
        entries[..3]
            .iter()
            .map(|e| (e.namespace.as_str(), e.key.as_str(), e.value.clone()))
            .collect::<Vec<_>>(),
        vec![
            (
                "mf",
                "logic_pubkey",
                mf_bundle::NvsValue::Blob(hex::decode(pubkey.trim()).unwrap())
            ),
            ("mf", "product_id", mf_bundle::NvsValue::U16(pid)),
            (
                "mf",
                "product_name",
                mf_bundle::NvsValue::Str("demo".into())
            ),
        ]
    );

    let keys: Vec<_> = entries[3..].iter().map(|e| e.key.as_str()).collect();
    assert_eq!(keys, ["passcode", "discrim"]);
    let public = mf_bundle::NvsValue::U32(mf_bundle::DEFAULT_MATTER_PASSCODE);
    assert_ne!(entries[3].value, public);

    // The next build has the same code
    ok(bin()
        .current_dir(&dir)
        .args(["build", "--no-link", "--seq", "42", "--out", "again"])
        .output()
        .unwrap());
    let again = std::fs::read(dir.join("again/fctry.bin")).unwrap();
    assert_eq!(mf_bundle::parse_nvs(&again).unwrap(), entries);

    // logic.ota: CSA Matter OTA image wrapping the signed MTLG bundle.
    let ota = std::fs::read(build.join("logic.ota")).unwrap();
    let parsed = mf_bundle::parse_matter_ota(&ota).unwrap();
    assert_eq!(parsed.header.vendor_id, 0xFFF1);
    assert_eq!(parsed.header.product_id, pid);
    assert_eq!(parsed.header.software_version, 42);
    assert_eq!(parsed.payload, bytes);
    let out = ok(bin()
        .arg("ota-info")
        .arg(build.join("logic.ota"))
        .output()
        .unwrap());
    assert!(
        out.contains("CSA Matter OTA image") && out.contains("(VALID"),
        "{out}"
    );
    assert!(
        out.contains("MTLG logic bundle") && out.contains("signature     VALID"),
        "{out}"
    );
    let mut t = ota.clone();
    *t.last_mut().unwrap() ^= 1;
    std::fs::write(build.join("tampered.ota"), &t).unwrap();
    let out = bin()
        .arg("ota-info")
        .arg(build.join("tampered.ota"))
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("digest mismatch"));

    // `info` finds .matterforge/signing.key next to the build dir and verifies the signature.
    let out = ok(bin().arg("info").arg(&lbc).output().unwrap());
    assert!(out.contains("signature     VALID"), "{out}");
    assert!(out.contains("bundle_seq    42"), "{out}");
    assert!(out.contains("matches toolchain"), "{out}");
    assert!(out.contains("1 endpoints, 2 buses"), "{out}");
    assert!(out.contains("magic 0xacfb"), "{out}");

    // Tampering is detected.
    let mut t = bytes.clone();
    let last = t.len() - 1;
    t[last] ^= 0xFF;
    let tampered = build.join("tampered.lbc");
    std::fs::write(&tampered, &t).unwrap();
    let out = bin().arg("info").arg(&tampered).output().unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).contains("INVALID"));

    // Automatic sequence numbers are strictly monotonic.
    ok(bin()
        .current_dir(&dir)
        .args(["build", "--no-link"])
        .output()
        .unwrap());
    let s1 = mf_bundle::decode_bundle(&std::fs::read(&lbc).unwrap())
        .unwrap()
        .header
        .bundle_seq;
    ok(bin()
        .current_dir(&dir)
        .args(["build", "--no-link"])
        .output()
        .unwrap());
    let s2 = mf_bundle::decode_bundle(&std::fs::read(&lbc).unwrap())
        .unwrap()
        .header
        .bundle_seq;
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
            "button.onClick({ light }, (ctx, env) => {\n    env.light.toggle();",
            "button.onClick({}, (ctx, env) => {\n    light.toggle();",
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

/// Minimal HTTP server answering `responses` in order; returns `(request line, body)` per request.
fn serve(
    responses: Vec<&'static str>,
) -> (String, std::thread::JoinHandle<Vec<(String, Vec<u8>)>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let handle = std::thread::spawn(move || {
        let mut seen = Vec::new();
        for body in responses {
            let (mut sock, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(sock.try_clone().unwrap());
            let mut request_line = String::new();
            reader.read_line(&mut request_line).unwrap();
            let mut len = 0usize;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line == "\r\n" || line.is_empty() {
                    break;
                }
                if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    len = v.trim().parse().unwrap();
                }
            }
            let mut req_body = vec![0u8; len];
            reader.read_exact(&mut req_body).unwrap();
            sock.write_all(
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .as_bytes(),
            )
            .unwrap();
            seen.push((request_line, req_body));
        }
        seen
    });
    (addr, handle)
}

fn status_json(mask: u32) -> &'static str {
    Box::leak(
        format!(
            r#"{{"chip":"esp32c6","stdlib_fingerprint":"{}","linked_cluster_mask":{mask},"max_ota_seq":5,"product_id":{}}}"#,
            mf_bundle::MF_STDLIB_FINGERPRINT_HEX.trim(),
            mf_bundle::product_id_for_name("demo")
        )
        .into_boxed_str(),
    )
}

#[test]
fn push_posts_signed_logic_when_clusters_match() {
    let dir = init_project("push");
    // Firmware links on_off (bit 3) + level_control (bit 4): the logic-only update suffices.
    let (addr, server) = serve(vec![
        status_json(0b11000),
        r#"{"ok":true,"slot":"logic_b"}"#,
    ]);
    let out = ok(bin()
        .current_dir(&dir)
        .arg("push")
        .arg(&addr)
        .output()
        .unwrap());
    assert!(
        out.contains("plan        MTLG") && out.contains("pushed      MTLG"),
        "{out}"
    );
    let seen = server.join().unwrap();
    assert!(seen[0].0.starts_with("GET /api/status "), "{}", seen[0].0);
    assert!(seen[1].0.starts_with("POST /api/ota "), "{}", seen[1].0);
    let body = &seen[1].1;
    assert_eq!(
        body,
        &std::fs::read(dir.join(".matterforge/build/logic.lbc")).unwrap()
    );
    let key = mf_bundle::load_signing_key(&dir.join(".matterforge/signing.key")).unwrap();
    mf_bundle::verify_bundle(body, &key.verifying_key()).unwrap();
}

#[test]
fn push_needing_new_cluster_requires_sdk() {
    let dir = init_project("push-escalate");
    let home = dir.parent().unwrap().join("mf-home");
    // Firmware without on_off: escalation to MFOT needs an SDK to relink.
    let (addr, server) = serve(vec![status_json(0b1)]);
    let out = bin()
        .current_dir(&dir)
        .env("MATTERFORGE_HOME", &home)
        .env_remove("MATTERFORGE_SDK")
        .arg("push")
        .arg(&addr)
        .output()
        .unwrap();
    assert!(!out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stdout.contains("plan        MFOT") && stdout.contains("on_off"),
        "{stdout}"
    );
    assert!(stderr.contains("--sdk"), "{stderr}");
    assert_eq!(server.join().unwrap().len(), 1, "nothing was POSTed");
}

#[test]
fn flash_logic_only_uses_espflash_override() {
    let dir = init_project("flash");
    let log = dir.join("espflash.log");
    let fake = dir.join("fake-espflash");
    std::fs::write(
        &fake,
        format!("#!/bin/sh\necho \"$@\" >> '{}'\n", log.display()),
    )
    .unwrap();
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
    let out = ok(bin()
        .current_dir(&dir)
        .env("MATTERFORGE_ESPFLASH", &fake)
        .args(["flash", "--logic-only", "--port", "/dev/ttyACM0"])
        .output()
        .unwrap());
    assert!(out.contains("logic_a @ 0x3e0000"), "{out}");
    let calls = std::fs::read_to_string(&log).unwrap();
    assert_eq!(
        calls.trim(),
        format!(
            "write-bin --chip esp32c6 --port /dev/ttyACM0 0x3e0000 {}",
            dir.join(".matterforge/build/logic.lbc")
                .canonicalize()
                .unwrap()
                .display()
        )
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
    std::fs::write(sdk.join("link.rsp"), rsp).unwrap();
    std::fs::write(
        sdk.join("sdk-manifest.json"),
        r#"{ "schemaVersion": 1, "chip": "esp32c6", "radio": "wifi", "ld": "bin/riscv32-esp-elf-ld", "flash": { "flashSize": "4mb" } }"#,
    )
    .unwrap();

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
    let mffw = std::fs::read(build.join("firmware.mffw")).unwrap();
    mf_bundle::verify_envelope(&mffw, &vk).unwrap();
    let d = mf_bundle::decode_envelope(&mffw).unwrap();
    assert_eq!(d.header.kind, mf_bundle::OtaKind::Firmware);
    assert_eq!(d.firmware, fw);
    let combo = std::fs::read(build.join("combo.mfot")).unwrap();
    mf_bundle::verify_envelope(&combo, &vk).unwrap();
    let d = mf_bundle::decode_envelope(&combo).unwrap();
    assert_eq!(d.header.kind, mf_bundle::OtaKind::Combo);
    assert_eq!(d.header.chip_id, 0x000D);
    assert_eq!(d.header.product_id, mf_bundle::product_id_for_name("demo"));
    assert_eq!(d.header.fw_cluster_mask, 0b1000, "on_off");
    assert_eq!(d.header.fw_stdlib_fp, mf_bundle::MF_STDLIB_FINGERPRINT);
    assert_eq!(d.firmware, fw);
    assert_eq!(d.logic, lbc);
    let update =
        mf_bundle::parse_matter_ota(&std::fs::read(build.join("update.ota")).unwrap()).unwrap();
    assert_eq!(update.payload, combo);
    assert_eq!(update.header.software_version, d.header.ota_seq);
    let out = ok(bin()
        .arg("ota-info")
        .arg(build.join("update.ota"))
        .output()
        .unwrap());
    assert!(out.contains("MFOT (signed firmware + logic"), "{out}");
    assert!(
        out.contains("chip          esp32c6 (0x000d)") && out.contains("on_off"),
        "{out}"
    );
    assert_eq!(out.matches("signature     VALID").count(), 2, "{out}");
    let other = dir.parent().unwrap().join("other.key");
    ok(bin()
        .args(["keygen", "--out"])
        .arg(&other)
        .output()
        .unwrap());
    let out = bin()
        .arg("ota-info")
        .arg(build.join("combo.mfot"))
        .arg("--key")
        .arg(&other)
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).contains("INVALID"));

    // `push` escalates to MFOT when the running firmware lacks a needed cluster.
    let (addr, server) = serve(vec![status_json(0), r#"{"ok":true,"reboot":true}"#]);
    let out = ok(bin()
        .current_dir(&dir)
        .arg("push")
        .arg(&addr)
        .arg("--sdk")
        .arg(&sdk)
        .output()
        .unwrap());
    assert!(out.contains("pushed      MFOT"), "{out}");
    let seen = server.join().unwrap();
    assert!(seen[1].0.starts_with("POST /api/ota "));
    mf_bundle::verify_envelope(&seen[1].1, &vk).unwrap();
    assert_eq!(&seen[1].1[..4], b"MFOT");
    assert_eq!(seen[1].1, std::fs::read(build.join("combo.mfot")).unwrap());

    // A wrong-chip SDK is refused.
    std::fs::write(
        sdk.join("sdk-manifest.json"),
        r#"{ "chip": "esp32c3", "ld": "bin/riscv32-esp-elf-ld" }"#,
    )
    .unwrap();
    let out = bin()
        .current_dir(&dir)
        .arg("build")
        .arg("--sdk")
        .arg(&sdk)
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("targets esp32c3"));
}

#[test]
fn build_rejects_a_bundle_over_the_sdk_limits_before_linking() {
    let dir = init_project("sdk-limits");
    let sdk = dir.parent().unwrap().join("sdk");
    std::fs::create_dir_all(&sdk).unwrap();
    // The limits are checked before `ld` is needed, so no toolchain is involved.
    std::fs::write(sdk.join("link.rsp"), "").unwrap();
    let build_fails_with = |manifest: &str| {
        std::fs::write(sdk.join("sdk-manifest.json"), manifest).unwrap();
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

    let err = build_fails_with(
        r#"{ "sdk": "esp32c6-wifi", "chip": "esp32c6", "radio": "wifi",
             "vm": { "arena_bytes": 24576, "bytecode_max_bytes": 64, "bytecode_storage": "heap" } }"#,
    );
    assert!(
        err.contains("esp32c6-wifi SDK holds at most 64 bytes")
            && err.contains("vm.bytecode_max_bytes"),
        "{err}"
    );

    let err = build_fails_with(
        r#"{ "sdk": "esp32c6-wifi", "chip": "esp32c6", "radio": "wifi", "limits": { "max_device_endpoints": 0 } }"#,
    );
    assert!(
        err.contains("1 endpoints, but the esp32c6-wifi SDK supports at most 0")
            && err.contains("limits.max_device_endpoints"),
        "{err}"
    );
    assert!(!dir.join(".matterforge/build/firmware.elf").exists());
}

/// A project whose light needs the firmware features `light_link` and `ac_dimmer`, and an SDK from before them.
fn dimmer_project(name: &str) -> (PathBuf, PathBuf) {
    let dir = init_project(name);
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
    std::fs::write(
        sdk.join("sdk-manifest.json"),
        r#"{ "sdk": "esp32c6-wifi", "chip": "esp32c6", "radio": "wifi" }"#,
    )
    .unwrap();
    (dir, sdk)
}

/// Ignores the SDKs installed on this machine.
fn bin_without_sdk(dir: &Path) -> Command {
    let mut c = bin();
    c.current_dir(dir)
        .env("MATTERFORGE_HOME", dir.parent().unwrap().join("mf-home"))
        .env_remove("MATTERFORGE_SDK");
    c
}

#[test]
fn a_dimmer_needs_an_sdk_with_the_firmware_features() {
    let (dir, sdk) = dimmer_project("sdk-features");
    // Both the full build and the logic-only path, which replaces only the bundle on a device with the SDK's firmware
    for args in [&["build"][..], &["flash", "--logic-only"]] {
        let out = bin()
            .current_dir(&dir)
            .args(args)
            .arg("--sdk")
            .arg(&sdk)
            .output()
            .unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success());
        assert!(
            err.contains("needs light_link and ac_dimmer, but the esp32c6-wifi Core SDK")
                && err.contains("too old"),
            "{args:?}: {err}"
        );
    }

    let out = ok(bin()
        .arg("info")
        .arg(dir.join(".matterforge/build/logic.lbc"))
        .output()
        .unwrap());
    assert!(
        out.contains("#1 ac_dimmer gate=18 zero_cross=19") && out.contains("linked to endpoint 1"),
        "{out}"
    );
}

#[test]
fn push_sends_a_dimmer_only_to_firmware_with_its_features() {
    let (dir, old_sdk) = dimmer_project("push-features");
    let status = |features: &str| -> &'static str {
        let base = status_json(0b11000).strip_suffix('}').unwrap();
        Box::leak(format!("{base}{features}}}").into_boxed_str())
    };

    // Old firmware: every cluster is there, but logic alone would leave the lamp dead.
    let (addr, server) = serve(vec![status("")]);
    let out = bin_without_sdk(&dir)
        .arg("push")
        .arg(&addr)
        .output()
        .unwrap();
    assert!(!out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("plan        MFOT: device firmware lacks feature(s) light_link, ac_dimmer"),
        "{stdout}"
    );
    assert_eq!(server.join().unwrap().len(), 1, "nothing was POSTed");

    // The device answers for itself: an old SDK on this machine does not matter.
    let (addr, server) = serve(vec![
        status(r#","features":["light_link","ac_dimmer"]"#),
        r#"{"ok":true}"#,
    ]);
    let out = ok(bin_without_sdk(&dir)
        .arg("push")
        .arg(&addr)
        .arg("--sdk")
        .arg(&old_sdk)
        .output()
        .unwrap());
    assert!(out.contains("pushed      MTLG"), "{out}");
    assert_eq!(&server.join().unwrap()[1].1[..4], b"MTLG");

    // No answer to the status request: stop, even though the POST would go through.
    let (addr, server) = serve(vec!["not json"]);
    let out = bin_without_sdk(&dir)
        .arg("push")
        .arg(&addr)
        .output()
        .unwrap();
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains("error: the logic needs firmware with light_link and ac_dimmer")
            && err.contains("--force-firmware"),
        "{err}"
    );
    assert_eq!(server.join().unwrap().len(), 1, "nothing was POSTed");
}

#[test]
fn logic_only_artifacts_name_the_firmware_features_they_need() {
    let notes = |out: &str| -> Vec<String> {
        out.lines()
            .filter(|l| l.starts_with("note "))
            .map(String::from)
            .collect()
    };
    let build = |dir: &Path| {
        notes(&ok(bin_without_sdk(dir)
            .args(["build", "--no-link"])
            .output()
            .unwrap()))
    };
    let flash = |dir: &Path| {
        notes(&ok(bin_without_sdk(dir)
            .env("MATTERFORGE_ESPFLASH", "/usr/bin/true")
            .args(["flash", "--logic-only", "--port", "/dev/ttyACM0"])
            .output()
            .unwrap()))
    };

    let (dimmer, _) = dimmer_project("logic-only-notes");
    let [note] = &build(&dimmer)[..] else {
        panic!("one note")
    };
    assert!(
        note.contains("logic.ota needs") && note.contains("light_link and ac_dimmer"),
        "{note}"
    );
    let [note] = &flash(&dimmer)[..] else {
        panic!("one note")
    };
    assert!(
        note.contains("light_link and ac_dimmer") && note.contains("without --logic-only"),
        "{note}"
    );

    let relay = init_project("logic-only-no-notes");
    assert!(build(&relay).is_empty());
    assert!(flash(&relay).is_empty());
}

#[test]
fn every_command_that_evaluates_device_ts_prints_its_warnings_once() {
    let dir = init_project("warnings");
    // An on-disk SDK that has the warnings API: the embedded one plus a warning for each device
    let sdk = dir.join("packages/sdk");
    std::fs::create_dir_all(sdk.join("src")).unwrap();
    std::fs::write(
        sdk.join("package.json"),
        r#"{ "name": "@matterforge/sdk", "type": "module",
             "exports": { ".": "./src/index.ts", "./runtime": "./src/runtime.ts" } }"#,
    )
    .unwrap();
    std::fs::write(
        sdk.join("src/index.ts"),
        r#"import { defineDevice as define } from "mf-virtual:@matterforge/sdk";
export { boards } from "mf-virtual:@matterforge/sdk";
const warnings = new WeakMap<object, string[]>();
export function defineDevice(...args: unknown[]) {
  const ir = define(...args);
  warnings.set(ir, [`pin GPIO${ir.buses[0].pin} is a strapping pin`]);
  return ir;
}
export const getBuildWarnings = (ir: object) => warnings.get(ir) ?? [];
"#,
    )
    .unwrap();
    std::fs::write(
        sdk.join("src/runtime.ts"),
        "export * from \"mf-virtual:@matterforge/sdk/runtime\";\n",
    )
    .unwrap();

    let (addr, server) = serve(vec![status_json(0b11000), r#"{"ok":true}"#]);
    for args in [
        &["check"][..],
        &["build", "--no-link"],
        &["push", &addr],
        &["flash", "--logic-only", "--port", "/dev/ttyACM0"],
    ] {
        let out = Command::new(env!("CARGO_BIN_EXE_matterforge"))
            .current_dir(&dir)
            .env("MATTERFORGE_HOME", dir.parent().unwrap().join("mf-home"))
            .env("MATTERFORGE_ESPFLASH", "/usr/bin/true")
            .env_remove("MATTERFORGE_SDK")
            .env_remove("MATTERFORGE_PACKAGES")
            .args(args)
            .output()
            .unwrap();
        let err = String::from_utf8_lossy(&out.stderr).into_owned();
        ok(out);
        let warnings: Vec<_> = err.lines().filter(|l| l.contains("strapping")).collect();
        assert_eq!(
            warnings,
            ["warning: pin GPIO9 is a strapping pin"],
            "{args:?}: {err}"
        );
    }
    server.join().unwrap();
}

#[test]
fn check_accepts_the_esp32h2_board_with_its_thread_default() {
    let dir = init_project("h2-board");
    std::fs::write(
        dir.join("device.ts"),
        r#"import { boards, defineDevice } from "@matterforge/sdk";
export default defineDevice({ name: "h2", board: boards.esp32h2_devkit }, (dev) => {
  dev.matter.onOffLight({ id: "light", output: dev.gpioOut({ pin: 22 }) });
});
"#,
    )
    .unwrap();
    let out = ok(bin()
        .current_dir(&dir)
        .args(["check", "--json"])
        .output()
        .unwrap());
    let summary: serde_json::Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(summary["board"], "esp32h2-devkit");
    assert_eq!(summary["radio"], "thread");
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
