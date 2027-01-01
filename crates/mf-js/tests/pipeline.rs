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
fn ir_validation_accepts_thread_mtd_and_rejects_unknown_radios() {
    let mut ir: mf_js::DeviceBuildIR = serde_json::from_value(serde_json::json!({
        "schemaVersion": 1,
        "name": "mtd",
        "board": "esp32h2-devkit",
        "radio": "thread-mtd"
    }))
    .unwrap();
    ir.validate().unwrap();
    ir.radio = "bluetooth".into();
    assert!(ir
        .validate()
        .unwrap_err()
        .to_string()
        .contains("must be \"wifi\", \"thread\" or \"thread-mtd\""));
}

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

/// One light per output kind, plus a lambda that sets the dimmer directly.
const LIGHTS_DEVICE: &str = r#"import { defineDevice, boards } from "@matterforge/sdk";
export default defineDevice({ name: "lights", board: boards.esp32c6_devkit, radio: "thread" }, (dev) => {
  const relay = dev.gpioOut({ pin: 20 });
  const pwm = dev.pwm({ pin: 21, freqHz: 1000 });
  const dimmer = dev.acDimmer({ gatePin: 18, zeroCrossPin: 19, max: 1, zeroOffsetUs: -100, startBoostMs: 300, startBoostPower: 0.25 });
  const strip = dev.rmtLed({ pin: 22, ledCount: 1 });
  const spare = dev.pwm({ pin: 23, freqHz: 1000 });
  dev.matter.temperatureSensor({ id: "temp" });
  dev.matter.onOffLight({ id: "relay", output: relay });
  dev.matter.dimmableLight({ id: "pwm", output: pwm });
  dev.matter.dimmableLight({ id: "dimmer", output: dimmer });
  dev.matter.onOffLight({ id: "strip", output: strip });
  dev.every(1000, { dimmer }, (ctx, env) => env.dimmer.set(1));
});
"#;

#[test]
fn pwm_and_ac_dimmer_outputs_are_linked_in_the_config_instead_of_js() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("mf-js/lights");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("device.ts"), LIGHTS_DEVICE).unwrap();
    let out = check_device(
        &dir.join("device.ts"),
        &CheckOptions {
            no_write: true,
            ..opts("lights-out")
        },
    )
    .unwrap();

    let cfg = |id: usize| out.config.buses[id - 1].cfg.as_slice();
    let link_ep = 3u8; // "pwm" is the third endpoint
    assert_eq!(cfg(2), [21, 0, 0, 13, 0xE8, 3, 0, 0, 0, link_ep, 0]);
    assert_eq!(cfg(5)[9..], [0, 0], "no endpoint names the spare bus");
    #[rustfmt::skip]
    assert_eq!(
        cfg(3),
        [
            18, 19, 0, 0, // gate, zero cross, pull, inverted
            4, 0, // link_ep
            0x7B, 0x14, 0xFF, 0xFF, // 0.08 and 1 as Q16
            0x90, 0x01, 0x9C, 0xFF, // 400 ms, -100 us
            0x2C, 0x01, 0x00, 0x40, // 300 ms at 0.25
        ]
    );
    assert_eq!(
        out.ir().required_sdk_features(),
        ["light_link", "ac_dimmer"]
    );

    // Only gpio_out and rmt_led keep a JS handler.
    let handlers: Vec<(u8, u16)> = mf_js::output_bindings(out.ir())
        .unwrap()
        .iter()
        .map(|b| (b.bus_id, b.route.source_id))
        .collect();
    assert_eq!(handlers, [(1, 2), (4, 5)]);
    assert_eq!(out.routes.routes.len(), 3, "the timer + 2 output bindings");
    let script = format!(
        "{MOCK_MF}\n{}\n__mf_init(); __mf_dispatch(1, null); __mf_dispatch(2, true); __mf_dispatch(3, true);\n__calls.join('\\n')",
        out.runtime.es5
    );
    assert_eq!(
        eval_on_host(&script).unwrap_or_else(|e| panic!("{e}")),
        "pwmSet(3,65535)\ngpioWrite(1,1)\nrmtWriteLeds(4,[255,255,255])"
    );
}

#[test]
fn ac_dimmer_rules_are_enforced_on_the_ir() {
    let dimmer = |id: u8, gate: u8| serde_json::json!({ "id": id, "kind": "ac_dimmer", "gatePin": gate, "zeroCrossPin": 19 });
    let with = |mut bus: serde_json::Value, key: &str, value: serde_json::Value| {
        bus[key] = value;
        bus
    };
    let validate_on = |board: &str, buses: Vec<serde_json::Value>| {
        let ir: mf_js::DeviceBuildIR = serde_json::from_value(serde_json::json!({
            "schemaVersion": 1, "name": "d", "board": board, "buses": buses,
            "endpoints": [{ "localId": 1, "slug": "l", "name": "L", "deviceTypeId": 257, "clusterIds": [6, 8], "outputBusId": 1 }]
        }))
        .unwrap();
        ir.validate().map_err(|e| e.to_string())
    };
    let validate = |buses| validate_on("esp32c6-devkit", buses);

    validate(vec![dimmer(1, 18), dimmer(2, 20), dimmer(3, 21)]).unwrap();
    validate(vec![with(dimmer(1, 18), "min", 0.into())]).unwrap();
    let first = || dimmer(1, 18);
    let cases = [
        (
            vec![first(), dimmer(2, 20), dimmer(3, 21), dimmer(4, 22)],
            "at most 3",
        ),
        (
            vec![first(), with(dimmer(2, 20), "zeroCrossPin", 21.into())],
            "share one zero-cross input",
        ),
        (
            vec![first(), with(dimmer(2, 20), "zeroOffsetUs", 5.into())],
            "share one zero-cross input",
        ),
        (vec![first(), dimmer(2, 18)], "GPIO18 is also used by bus 2"),
        (
            vec![
                first(),
                serde_json::json!({ "id": 2, "kind": "gpio_out", "pin": 19 }),
            ],
            "GPIO19 is also used by bus 2 (gpio_out)",
        ),
        (vec![dimmer(1, 19)], "must be different pins"),
        (vec![with(first(), "max", 1.01.into())], "number in 0..1"),
        (vec![with(first(), "max", 0.08.into())], "below"),
        // Q16 0 means "full power" in the firmware struct.
        (
            vec![with(with(first(), "min", 0.into()), "max", 0.000001.into())],
            "below",
        ),
        (vec![with(first(), "startBoostPower", 0.into())], "above 0"),
        (vec![with(first(), "rampMs", 0.into())], "10..10000"),
        (
            vec![with(first(), "zeroOffsetUs", (-2001).into())],
            "-2000..2000",
        ),
        (vec![with(first(), "startBoostMs", 2001.into())], "0..2000"),
    ];
    for (buses, expected) in cases {
        let err = validate(buses).unwrap_err();
        assert!(err.contains(expected), "expected `{expected}` in: {err}");
    }
    let err = validate_on("esp32c3-devkit", vec![first()]).unwrap_err();
    assert!(err.contains("no MCPWM"), "{err}");
    // No pin table: the chip is not an ESP32-C6
    assert!(validate_on("esp32c61-devkit", vec![first()]).is_err());

    // Without a board the CLI builds for an ESP32-C6
    for board in ["esp32c6-devkit", ""] {
        validate_on(board, vec![first()]).unwrap();
        let err = validate_on(board, vec![dimmer(1, 13)]).unwrap_err();
        assert!(
            err.contains(
                "bus 1 (ac_dimmer): `gatePin` GPIO13 is also wired to the USB D+ and can be high during reset, \
                 which would switch the mains lamp on; use another pin, e.g. GPIO20, GPIO21, GPIO22, GPIO23"
            ),
            "{err}"
        );
    }
    let err = validate(vec![with(dimmer(1, 9), "inverted", true.into())]).unwrap_err();
    assert!(err.contains("can be low during reset"), "{err}");
}

/// The pin tables of `DeviceBuildIR::validate` are a copy of packages/sdk/src/boards.ts.
#[test]
fn ac_dimmer_pins_match_the_boards_of_the_sdk() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("mf-js/boards");
    std::fs::create_dir_all(&dir).unwrap();
    let boards_ts = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packages/sdk/src/boards.ts");
    std::fs::write(
        dir.join("device.ts"),
        format!(
            "import {{ boards }} from {:?};\nexport default {{ schemaVersion: 1, name: \"boards\", boards }};\n",
            boards_ts.canonicalize().unwrap()
        ),
    )
    .unwrap();
    let eval = evaluate_device(&dir.join("device.ts"), SdkSource::Embedded).unwrap();
    let json: serde_json::Value = serde_json::from_str(&eval.ir_json).unwrap();

    let mut checked = 0;
    for board in json["boards"].as_object().unwrap().values() {
        let id = board["id"].as_str().unwrap();
        let validate = |gate: u64, zero_cross: u64| {
            let ir: mf_js::DeviceBuildIR = serde_json::from_value(serde_json::json!({
                "schemaVersion": 1, "name": "d", "board": id,
                "buses": [{ "id": 1, "kind": "ac_dimmer", "gatePin": gate, "zeroCrossPin": zero_cross }]
            }))
            .unwrap();
            ir.validate().map_err(|e| e.to_string())
        };
        if board["limits"]["acDimmer"] == 0 {
            assert!(validate(0, 1).unwrap_err().contains("no MCPWM"), "{id}");
            continue;
        }
        checked += 1;
        let gpio: Vec<u64> = serde_json::from_value(board["gpio"].clone()).unwrap();
        let function = |table: &str, pin: u64| board[table][pin.to_string()].as_str();
        let gate_risk = |pin| function("strapping", pin).or(function("shared", pin));
        let safe: Vec<u64> = gpio
            .iter()
            .copied()
            .filter(|p| gate_risk(*p).is_none())
            .collect();
        for pin in 0..=60 {
            let other = *safe.iter().find(|p| **p != pin).unwrap();
            let unusable = (!gpio.contains(&pin))
                .then(|| function("reserved", pin).unwrap_or("does not exist"));
            for (role, result, problem) in [
                ("gatePin", validate(pin, other), unusable.or(gate_risk(pin))),
                ("zeroCrossPin", validate(other, pin), unusable),
            ] {
                match (result, problem) {
                    (Ok(()), None) => {}
                    (Err(err), Some(why)) => assert!(
                        err.contains(&format!("`{role}` GPIO{pin} ")) && err.contains(why),
                        "{id}: expected `{why}` in: {err}"
                    ),
                    (result, problem) => {
                        panic!("{id} {role} GPIO{pin}: {result:?}, boards.ts: {problem:?}")
                    }
                }
            }
        }
    }
    assert_eq!(checked, 2, "ESP32-C6 and ESP32-H2");
}

/// The real SDK, when `npm run build` has made its Matter model (the CLI tests use a stand-in).
#[test]
fn build_warnings_come_out_of_the_sdk() {
    let sdk = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packages/sdk");
    if !sdk.join("dist/matter-model.bundle.js").is_file() {
        eprintln!("packages/sdk/dist not built; skipping");
        return;
    }
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("mf-js/warnings");
    std::fs::create_dir_all(&dir).unwrap();
    let device = dir.join("device.ts");
    let source = |zero_cross: u8| {
        format!(
            r#"import {{ boards, defineDevice }} from "@matterforge/sdk";
export default defineDevice({{ name: "warnings", board: boards.esp32c6_devkit }}, (dev) => {{
  dev.matter.dimmableLight({{ id: "lamp", output: dev.acDimmer({{ gatePin: 18, zeroCrossPin: {zero_cross} }}) }});
}});
"#
        )
    };
    std::fs::write(&device, source(9)).unwrap();
    let eval = evaluate_device(&device, SdkSource::Auto).unwrap();
    assert_eq!(eval.warnings.len(), 1, "{:?}", eval.warnings);
    assert!(
        eval.warnings[0].contains("zeroCrossPin GPIO9 is a strapping pin"),
        "{:?}",
        eval.warnings
    );
    assert!(!eval.ir_json.contains("strapping"), "{}", eval.ir_json);
    // The embedded SDK has no `getBuildWarnings`
    let embedded = evaluate_device(&device, SdkSource::Embedded).unwrap();
    assert!(embedded.warnings.is_empty(), "{:?}", embedded.warnings);

    std::fs::write(&device, source(19)).unwrap();
    let eval = evaluate_device(&device, SdkSource::Auto).unwrap();
    assert!(eval.warnings.is_empty(), "{:?}", eval.warnings);
}

#[test]
fn a_linked_bus_drives_one_endpoint_and_needs_on_off() {
    let ir = |clusters: [u32; 2]| -> mf_js::DeviceBuildIR {
        let ep = |id: u16, cluster: u32| serde_json::json!({ "localId": id, "slug": format!("e{id}"), "name": "E", "deviceTypeId": 256, "clusterIds": [cluster], "outputBusId": id });
        serde_json::from_value(serde_json::json!({
            "schemaVersion": 1, "name": "d",
            "buses": [{ "id": 1, "kind": "pwm", "pin": 4 }, { "id": 2, "kind": "pwm", "pin": 5 }],
            "endpoints": [ep(1, clusters[0]), ep(2, clusters[1])]
        }))
        .unwrap()
    };
    // A fan has no OnOff to follow: its lambdas drive the bus.
    assert_eq!(
        ir([0x0006, 0x0202]).linked_outputs(),
        [(1, 1)].into_iter().collect()
    );
    assert!(ir([0x0202, 0x0202]).required_sdk_features().is_empty());

    let mut shared = ir([0x0006, 0x0006]);
    shared.validate().unwrap();
    shared.endpoints[1].output_bus_id = Some(1);
    let err = shared.validate().unwrap_err().to_string();
    assert!(err.contains("already drives another endpoint"), "{err}");
}

/// CurrentLevel and OnOff have the same attribute id, so a route also says which cluster it means.
#[test]
fn routes_name_the_watched_cluster() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("mf-js/watched-cluster");
    std::fs::create_dir_all(&dir).unwrap();
    let device = dir.join("device.ts");
    std::fs::write(
        &device,
        r#"import { boards, defineDevice } from "@matterforge/sdk";
export default defineDevice({ name: "watched", board: boards.esp32c6_devkit }, (dev) => {
  const lamp = dev.matter.endpoint({ id: "lamp", deviceType: "DimmableLight", clusters: ["on_off", "level_control"] });
  lamp.onAttributeChange("level_control", 0, {}, (ctx, env, level) => { __mf.log(1, "" + level); });
  lamp.onChange({}, (ctx, env, on) => { __mf.log(1, "" + on); });
  dev.matter.endpoint({ id: "fan", deviceType: "Fan", clusters: ["fan_control", "on_off"], output: dev.gpioOut(3) });
});
"#,
    )
    .unwrap();
    let out = check_device(
        &device,
        &CheckOptions {
            no_write: true,
            ..opts("watched-cluster")
        },
    )
    .unwrap();
    let watched: Vec<(u16, u8)> = out
        .routes
        .routes
        .iter()
        .map(|r| (r.source_id, r.cluster))
        .collect();
    assert_eq!(watched, [(1, 2), (1, 1), (2, 2)]);

    let mut ir = out.ir().clone();
    ir.lambdas[0].cluster_id = Some(0x0300);
    let err = ir.routes_section(&[]).unwrap_err().to_string();
    assert!(err.contains("has no cluster 0x0300"), "{err}");
}
