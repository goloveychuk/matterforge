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

#[test]
fn push_posts_signed_bundle() {
    let dir = init_project("push");
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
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
        let mut body = vec![0u8; len];
        reader.read_exact(&mut body).unwrap();
        sock.write_all(
            b"HTTP/1.1 200 OK\r\nContent-Length: 15\r\nConnection: close\r\n\r\n{\"slot\":\"b\"}  ",
        )
        .unwrap();
        (request_line, body)
    });
    let out = ok(bin()
        .current_dir(&dir)
        .arg("push")
        .arg(addr.to_string())
        .output()
        .unwrap());
    assert!(out.contains("pushed"), "{out}");
    let (request_line, body) = server.join().unwrap();
    assert!(
        request_line.starts_with("POST /api/logic "),
        "{request_line}"
    );
    assert_eq!(
        body,
        std::fs::read(dir.join(".matterforge/build/logic.lbc")).unwrap()
    );
    let key = mf_bundle::load_signing_key(&dir.join(".matterforge/signing.key")).unwrap();
    mf_bundle::verify_bundle(&body, &key.verifying_key()).unwrap();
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
    assert_eq!(std::fs::read(build.join("firmware.bin")).unwrap()[0], 0xE9);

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
