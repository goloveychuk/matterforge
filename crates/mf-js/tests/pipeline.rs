//! End-to-end: device.ts (TS) → rquickjs → DeviceBuildIR → runtime.es5.js (swc) → mquickjs -m32 bytecode.

use std::path::{Path, PathBuf};

use mf_bundle::{SourceKind, JS_BYTECODE_MAGIC, JS_BYTECODE_VERSION_32};
use mf_js::{check_device, eval_on_host, evaluate_device, CheckOptions, JsError, SdkSource};

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
        .join("device.ts")
}

fn opts(name: &str) -> CheckOptions {
    let out = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("mf-js")
        .join(name);
    CheckOptions {
        sdk_source: SdkSource::Embedded,
        out_dir: Some(out),
        no_write: false,
    }
}

/// `__mf` mock recording every host call, evaluated before the generated runtime.
const MOCK_MF: &str = r#"
var __calls = [];
function __rec(name, args) {
  var parts = [];
  for (var i = 0; i < args.length; i++) {
    var a = args[i];
    parts.push(a instanceof Uint8Array ? "[" + a.join(",") + "]" : (typeof a === "string" ? a : JSON.stringify(a)));
  }
  __calls.push(name + "(" + parts.join(",") + ")");
}
var __mf = {
  log: function () { __rec("log", arguments); },
  nowMs: function () { return 1000; },
  after: function () { __rec("after", arguments); },
  every: function () { __rec("every", arguments); },
  clearTimer: function () { __rec("clearTimer", arguments); },
  gpioRead: function () { __rec("gpioRead", arguments); return 1; },
  gpioWrite: function () { __rec("gpioWrite", arguments); },
  i2cWriteRead: function (bus, addr, tx, rxLen) {
    __rec("i2cWriteRead", arguments);
    var r = new Uint8Array(rxLen);
    for (var i = 0; i < rxLen; i++) r[i] = (i * 37 + 11) & 255;
    return r;
  },
  pwmSet: function () { __rec("pwmSet", arguments); },
  adcReadMv: function () { return 1234; },
  uartWrite: function () { __rec("uartWrite", arguments); },
  uartRead: function () { return new Uint8Array(0); },
  rmtTxPulses: function () { __rec("rmtTxPulses", arguments); },
  rmtWriteLeds: function () { __rec("rmtWriteLeds", arguments); },
  kvGet: function () { return null; },
  kvSet: function () { __rec("kvSet", arguments); },
  matterSet: function () { __rec("matterSet", arguments); },
  matterGet: function (ep, cluster, attr) { return cluster === 0x0402 ? 2900 : null; },
  matterInvoke: function () { __rec("matterInvoke", arguments); }
};
"#;

#[test]
fn rquickjs_evaluates_typescript_device_into_ir() {
    let eval = evaluate_device(&fixture("living-room"), SdkSource::Embedded).unwrap();
    let ir = &eval.ir;
    assert_eq!(ir.schema_version, 1);
    assert_eq!(ir.name, "living-room");
    assert_eq!(ir.board, "esp32c6-devkit");
    assert_eq!(ir.radio, "wifi");
    assert!(ir.bridge);

    let kinds: Vec<(u8, &str)> = ir.buses.iter().map(|b| (b.id, b.kind.as_str())).collect();
    assert_eq!(kinds, vec![(1, "i2c"), (2, "gpio_in"), (3, "gpio_out")]);
    assert_eq!(ir.buses[0].params["freqHz"], 400_000);
    assert_eq!(ir.buses[0].params["clockStretchMs"], 150);

    let eps: Vec<(u16, &str, u16, Vec<u32>)> = ir
        .endpoints
        .iter()
        .map(|e| {
            (
                e.local_id,
                e.slug.as_str(),
                e.device_type_id,
                e.cluster_ids.clone(),
            )
        })
        .collect();
    assert_eq!(
        eps,
        vec![
            (1, "floor-lamp/light", 0x0100, vec![0x0006]),
            (2, "bme/temperature", 0x0302, vec![0x0402]),
            (3, "bme/humidity", 0x0307, vec![0x0405]),
        ]
    );
    assert_eq!(ir.endpoints[0].output_bus_id, Some(3));
    assert_eq!(
        ir.endpoints[0].device_type_name.as_deref(),
        Some("OnOffLight")
    );

    assert_eq!(ir.device_modules.len(), 2);
    assert_eq!(
        ir.device_modules[0].specifier,
        "@matterforge/drivers/bme280/device"
    );
    assert_eq!(
        ir.device_modules[0].config["bus"],
        serde_json::json!({ "__mf_bus": 1 })
    );
    assert_eq!(
        ir.device_modules[0].config["temperature"],
        serde_json::json!({ "__mf_ep": 2 })
    );
    assert!(ir.device_modules[1]
        .resolved_path
        .as_deref()
        .unwrap()
        .ends_with("fan.device.ts"));

    let l: Vec<(u16, &str, u16, u16)> = ir
        .lambdas
        .iter()
        .map(|l| (l.handler_id, l.source_kind.as_str(), l.source_id, l.param))
        .collect();
    assert_eq!(
        l,
        vec![
            (1, "driver_poll", 1, 30),
            (2, "driver_poll", 2, 10),
            (3, "gpio_click", 2, 0),
            (4, "timer_interval", 1, 600)
        ]
    );
    let click = &ir.lambdas[2];
    assert_eq!(click.env["light"], serde_json::json!({ "__mf_ep": 1 }));
    assert_eq!(
        click.env["limits"],
        serde_json::json!({ "maxC": 28, "minC": 16 })
    );
    assert_eq!(click.env["mode"], "auto");
    // TS types were stripped by swc before QuickJS saw the code; ES2022 syntax is preserved.
    assert!(!click.source.contains(": number"), "{}", click.source);
    assert!(
        click.source.contains("#count") && click.source.contains("=>"),
        "{}",
        click.source
    );
    assert!(eval.modules.iter().any(|m| m.ends_with("pins.ts")));
}

#[test]
fn full_check_downlevels_to_es5_and_compiles_32bit_bytecode() {
    let out = check_device(&fixture("living-room"), &opts("living-room")).unwrap();

    // runtime.es5.js written for inspection.
    let es5 = std::fs::read_to_string(out.out_dir.join("runtime.es5.js")).unwrap();
    assert_eq!(es5, out.runtime.es5);
    assert!(es5.contains("globalThis.__mf_init") && es5.contains("globalThis.__mf_dispatch"));
    for es6 in ["=>", "class ", "const ", "let ", "`", "...", "#count"] {
        // Only helper error strings may mention "class"; none of the ES2015+ forms survive.
        if es6 == "class " {
            continue;
        }
        assert!(!es5.contains(es6), "`{es6}` survived downleveling");
    }
    assert!(out
        .runtime
        .bundled_modules
        .iter()
        .any(|m| m.ends_with("fan.device.ts")));
    assert!(out
        .runtime
        .bundled_modules
        .iter()
        .any(|m| m.ends_with("util.ts")));
    assert!(out
        .runtime
        .bundled_modules
        .iter()
        .any(|m| m.contains("bme280/device")));

    // Embedded mquickjs -m32: canonical base_addr == 0 32-bit bytecode.
    assert_eq!(out.bytecode.magic(), JS_BYTECODE_MAGIC);
    assert_eq!(&out.bytecode.bytes[..2], &[0xfb, 0xac]);
    assert_eq!(out.bytecode.version, JS_BYTECODE_VERSION_32);
    assert_eq!(out.bytecode.base_addr(), 0);
    assert_eq!(
        std::fs::read(out.out_dir.join("runtime.mqjs32.bin")).unwrap(),
        out.bytecode.bytes
    );

    // Sections.
    assert_eq!(out.cluster_ids, vec![0x0006, 0x0402, 0x0405]);
    assert_eq!(out.config.endpoints.len(), 3);
    assert_eq!(out.config.buses.len(), 3);
    assert_eq!(out.routes.routes.len(), 5, "4 lambdas + 1 output binding");
    let binding = out.routes.routes[4];
    assert_eq!(
        (
            binding.source_id,
            binding.source_kind,
            binding.handler_id,
            binding.param
        ),
        (1, SourceKind::MatterAttr, 5, 0)
    );

    // The bundle packs, signs and verifies.
    let key = mf_bundle::generate_keypair();
    let lbc = out.logic_bundle(7).encode_signed(&key).unwrap();
    mf_bundle::verify_bundle(&lbc, &key.verifying_key()).unwrap();
    let decoded = mf_bundle::decode_bundle(&lbc).unwrap();
    mf_bundle::check_compat(&decoded.header, &decoded.bundle.bytecode).unwrap();
}

#[test]
fn generated_runtime_executes_under_host_mquickjs() {
    let out = check_device(
        &fixture("living-room"),
        &CheckOptions {
            no_write: true,
            ..opts("exec")
        },
    )
    .unwrap();
    let script = format!(
        "{MOCK_MF}\n{}\n__mf_init();\n__mf_dispatch(3, null);\n__mf_dispatch(2, null);\n__mf_dispatch(1, null);\n__mf_dispatch(4, null);\n__mf_dispatch(5, true);\n__mf_dispatch(99, null);\n__calls.join('\\n')",
        out.runtime.es5
    );
    let calls = eval_on_host(&script).unwrap_or_else(|e| panic!("{e}"));
    let calls: Vec<&str> = calls.lines().collect();
    let expect = [
        // __mf_init: BME280 calibration + config writes
        "i2cWriteRead(1,118,[136],26)",
        "i2cWriteRead(1,118,[242,1],0)",
        // gpio_click lambda (ES2022 class/destructuring/spread/template literal, downleveled)
        "matterInvoke(1,6,2,null)",
        "log(2,clicks=1 max=28 extra=minC|mode|auto)",
        // fan.device.ts poll
        "log(2,fan: poll #1 -> off)",
        // timer lambda: temperature 29.00 °C > 28 → light off
        "matterInvoke(1,6,0,null)",
        // output binding
        "gpioWrite(3,1)",
        "log(1,__mf_dispatch: unknown handler 99)",
    ];
    for e in expect {
        assert!(
            calls.contains(&e),
            "missing `{e}` in:\n{}",
            calls.join("\n")
        );
    }
    assert!(
        calls.iter().any(|c| c.starts_with("matterSet(2,1026,0,")),
        "{calls:?}"
    );
    assert!(
        calls.iter().any(|c| c.starts_with("matterSet(3,1029,0,")),
        "{calls:?}"
    );
}

#[test]
fn lambda_capturing_undeclared_variable_fails_at_build_time() {
    let err = check_device(
        &fixture("leaky"),
        &CheckOptions {
            no_write: true,
            ..opts("leaky")
        },
    )
    .unwrap_err();
    let msg = err.to_string();
    assert!(matches!(err, JsError::Isolation(_)), "{msg}");
    assert!(
        msg.contains("`light`") && msg.contains("`threshold`"),
        "{msg}"
    );
    assert!(msg.contains("lambda #1 (gpio_click on bus 1)"), "{msg}");
}

/// Auto mode: an on-disk `packages/sdk` (found by walking up from device.ts) wins over the embedded
/// SDK, and `@matter/model` loads `packages/sdk/dist/matter-model.bundle.js` with the host prelude
/// globals (`performance`, `URL`, `TextEncoder`/`TextDecoder`, `console`) in place.
#[test]
fn on_disk_sdk_and_matter_model_bundle_are_preferred() {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("mf-js")
        .join("on-disk-sdk");
    let _ = std::fs::remove_dir_all(&root);
    let sdk = root.join("packages/sdk");
    std::fs::create_dir_all(sdk.join("src")).unwrap();
    std::fs::create_dir_all(sdk.join("dist")).unwrap();
    std::fs::write(
        sdk.join("package.json"),
        r#"{ "name": "@matterforge/sdk", "type": "module",
             "exports": { ".": "./src/index.ts", "./runtime": "./src/runtime.ts" } }"#,
    )
    .unwrap();
    std::fs::write(
        sdk.join("src/index.ts"),
        "export * from \"mf-virtual:@matterforge/sdk\";\nexport const ON_DISK: boolean = true;\n",
    )
    .unwrap();
    std::fs::write(
        sdk.join("src/runtime.ts"),
        "export * from \"mf-virtual:@matterforge/sdk/runtime\";\n",
    )
    .unwrap();
    std::fs::write(
        sdk.join("dist/matter-model.bundle.js"),
        r#"const t0 = performance.now();
const enc = new TextEncoder().encode("Matter ✓");
const dec = new TextDecoder().decode(enc);
const url = new URL("https://csa-iot.org/spec").href;
console.log("matter-model bundle loaded");
export const Matter = { revision: "1.6.1", bytes: enc.length, roundTrip: dec, url, timed: typeof t0 === "number" };
"#,
    )
    .unwrap();
    let proj = root.join("proj");
    std::fs::create_dir_all(&proj).unwrap();
    std::fs::write(
        proj.join("device.ts"),
        r#"import { defineDevice, ON_DISK } from "@matterforge/sdk";
import { Matter } from "@matter/model";
export default defineDevice({ name: `model-${Matter.revision}-${Matter.bytes}-${Matter.roundTrip === "Matter ✓"}-${ON_DISK}` }, (dev) => {
  const light = dev.onOffLight("lamp", { name: Matter.url });
  dev.every(5000, { light }, (ctx, env) => env.light.toggle());
});
"#,
    )
    .unwrap();

    let eval = evaluate_device(&proj.join("device.ts"), SdkSource::Auto).unwrap();
    assert_eq!(eval.ir.name, "model-1.6.1-10-true-true");
    assert_eq!(eval.ir.endpoints[0].name, "https://csa-iot.org/spec");
    assert!(
        eval.console
            .iter()
            .any(|l| l.contains("matter-model bundle loaded")),
        "{:?}",
        eval.console
    );
    assert!(
        eval.modules
            .iter()
            .any(|m| m.ends_with("dist/matter-model.bundle.js")),
        "{:?}",
        eval.modules
    );
    assert!(
        eval.modules
            .iter()
            .any(|m| m.ends_with("packages/sdk/src/index.ts")),
        "{:?}",
        eval.modules
    );

    // The device runtime comes from the on-disk SDK's `./runtime` export.
    let out = check_device(
        &proj.join("device.ts"),
        &CheckOptions {
            sdk_source: SdkSource::Auto,
            out_dir: None,
            no_write: true,
        },
    )
    .unwrap();
    assert!(
        out.runtime
            .bundled_modules
            .iter()
            .any(|m| m.ends_with("packages/sdk/src/runtime.ts")),
        "{:?}",
        out.runtime.bundled_modules
    );
    assert_eq!(out.bytecode.magic(), JS_BYTECODE_MAGIC);
}

#[test]
fn in_memory_modules_reproduce_the_native_runtime_byte_for_byte() {
    let out = check_device(
        &fixture("living-room"),
        &CheckOptions {
            no_write: true,
            ..opts("living-room-memory")
        },
    )
    .unwrap();
    // What the browser sees: the IR as JSON plus the project files as a path -> source map.
    let ir: mf_js::DeviceBuildIR =
        serde_json::from_str(&serde_json::to_string(out.ir()).unwrap()).unwrap();
    let mut files = serde_json::Map::new();
    for entry in std::fs::read_dir(&out.project_dir).unwrap() {
        let path = entry.unwrap().path();
        files.insert(
            path.to_string_lossy().into_owned(),
            std::fs::read_to_string(&path).unwrap().into(),
        );
    }
    let modules = mf_js::MemoryModules::from_json(&serde_json::Value::Object(files).to_string())
        .unwrap()
        .with_root(&out.project_dir);
    let rt = mf_js::generate_runtime(&ir, &modules).unwrap();
    assert_eq!(rt.es5, out.runtime.es5);
    assert_eq!(rt.source, out.runtime.source);
    assert_eq!(rt.synthetic_routes, out.runtime.synthetic_routes);
    assert_eq!(rt.bundled_modules, out.runtime.bundled_modules);

    // A missing project file is reported, not silently replaced.
    let empty = mf_js::MemoryModules::new().with_root(&out.project_dir);
    assert!(mf_js::generate_runtime(&ir, &empty).is_err());
}

#[test]
fn logic_bundle_for_ir_matches_check_output() {
    let out = check_device(
        &fixture("living-room"),
        &CheckOptions {
            no_write: true,
            ..opts("living-room-ir-bundle")
        },
    )
    .unwrap();
    let from_ir = mf_js::logic_bundle_for_ir(
        out.ir(),
        out.bytecode.bytes.clone(),
        11,
        out.bytecode.version,
    )
    .unwrap();
    assert_eq!(from_ir, out.logic_bundle(11));
    let routes: Vec<_> = mf_js::output_bindings(out.ir())
        .unwrap()
        .into_iter()
        .map(|b| b.route)
        .collect();
    assert_eq!(routes, out.runtime.synthetic_routes);
}
