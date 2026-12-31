//! Device code generator ("Zero AST capture-walking", option M2).
//!
//! DeviceBuildIR → one self-contained device script:
//! * every `.device.ts` module (and its relative / npm imports) bundled into a tiny CommonJS registry,
//! * every explicit-`env` lambda wrapped in an isolated strict-mode function `(ctx, env, arg)`,
//!   with `{ "__mf_ep": id }` / `{ "__mf_bus": id }` hydrated into handle objects over `__mf.*`,
//! * `globalThis.__mf_init` / `globalThis.__mf_dispatch(handlerId, arg)` entrypoints,
//!
//! then downleveled TypeScript/ES2022 → strict ES5 with `swc`.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use mf_bundle::{BusKind, RouteEntry, SourceKind};

use crate::ir::DeviceBuildIR;
use crate::modules::{ModuleId, ModuleSource};
use crate::transform::{
    analyze_lambda, device_module_to_cjs, downlevel_to_es5, SourceLang, DEVICE_GLOBALS,
};
use crate::JsError;

/// The generated device runtime.
#[derive(Debug, Clone)]
pub struct GeneratedRuntime {
    /// Script before downleveling (ES2022, for debugging).
    pub source: String,
    /// Strict ES5 script handed to the mquickjs compiler (written to `runtime.es5.js`).
    pub es5: String,
    /// Routes for implicit handlers (e.g. endpoint `output` bus bindings).
    pub synthetic_routes: Vec<RouteEntry>,
    /// Files / embedded modules bundled for the device, in registry order.
    pub bundled_modules: Vec<String>,
}

/// Module registry (CommonJS-style) the bundled device modules and the SDK runtime live in.
const REGISTRY_PRELUDE: &str = r#""use strict";
var __mf_defs = {};
var __mf_cache = {};
function __mf_interop_default(m) {
  return m && m.__esModule ? m["default"] : m;
}
function __mf_export_star(target, source) {
  var keys = Object.keys(source), i;
  for (i = 0; i < keys.length; i++) {
    if (keys[i] !== "default" && keys[i] !== "__esModule") target[keys[i]] = source[keys[i]];
  }
}
function __mf_def(id, deps, factory) {
  __mf_defs[id] = { deps: deps, factory: factory };
}
function __mf_require(id) {
  var cached = __mf_cache[id];
  if (cached) return cached.exports;
  var def = __mf_defs[id];
  var m = { exports: {} };
  __mf_cache[id] = m;
  def.factory.call(m.exports, m, m.exports, function (spec) {
    var target = def.deps[spec];
    if (target === undefined) throw new Error("module not bundled: " + spec);
    return __mf_require(target);
  });
  return m.exports;
}
"#;

/// Specifier of the device-side runtime (`createRuntime` / `createDispatcher`), provided by the
/// on-disk `@matterforge/sdk` when present, else by the embedded copy.
pub const RUNTIME_SPECIFIER: &str = "@matterforge/sdk/runtime";

struct BundledFile {
    id: ModuleId,
    cjs: String,
    deps: BTreeMap<String, usize>,
}

struct Bundler<'a> {
    resolver: &'a dyn ModuleSource,
    index: BTreeMap<ModuleId, usize>,
    files: Vec<Option<BundledFile>>,
}

impl Bundler<'_> {
    fn add(&mut self, id: ModuleId) -> Result<usize, JsError> {
        if let Some(i) = self.index.get(&id) {
            return Ok(*i);
        }
        let idx = self.files.len() + 1;
        self.index.insert(id.clone(), idx);
        self.files.push(None);

        let (src, lang) = self.resolver.load(&id)?;
        let label = id.display();
        let code = device_module_to_cjs(&src, &label, lang)?;
        let allowed: BTreeSet<&str> = DEVICE_GLOBALS.iter().copied().collect();
        let bad: Vec<&String> = code
            .free_vars
            .iter()
            .filter(|v| !allowed.contains(v.as_str()))
            .collect();
        if !bad.is_empty() {
            return Err(JsError::Isolation(format!(
                "device module {label} references undeclared global(s) {}: device code may only use \
                 the MicroQuickJS stdlib and `__mf` (globals available: {})",
                bad.iter().map(|v| format!("`{v}`")).collect::<Vec<_>>().join(", "),
                DEVICE_GLOBALS.join(", ")
            )));
        }
        let mut deps = BTreeMap::new();
        for spec in &code.imports {
            let dep = self.resolver.resolve(Some(&id), spec)?;
            deps.insert(spec.clone(), self.add(dep)?);
        }
        self.files[idx - 1] = Some(BundledFile {
            id,
            cjs: code.cjs,
            deps,
        });
        Ok(idx)
    }
}

/// An implicit handler driving an endpoint's `gpio_out` or `rmt_led` `output` bus from its OnOff attribute. The firmware
/// drives `pwm` and `ac_dimmer` outputs itself ([`DeviceBuildIR::linked_outputs`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputBinding {
    pub endpoint_slug: String,
    pub bus_id: u8,
    /// ES5 handler body over `(ctx, env, arg)`.
    pub body: String,
    pub route: RouteEntry,
}

/// Implicit `output` bus bindings of an IR, numbered after the explicit lambdas. Their routes are
/// what [`GeneratedRuntime::synthetic_routes`] holds; they depend only on the IR, so a `logic.lbc`
/// can be packed (e.g. in the browser) without regenerating the runtime.
pub fn output_bindings(ir: &DeviceBuildIR) -> Result<Vec<OutputBinding>, JsError> {
    let mut out = Vec::new();
    let mut next_handler = ir.lambdas.iter().map(|l| l.handler_id).max().unwrap_or(0);
    for ep in &ir.endpoints {
        let Some(bus_id) = ep.output_bus_id else {
            continue;
        };
        let Some(cluster) = ir.watched_cluster(ep.local_id, 0x0006) else {
            continue;
        };
        let Some(bus) = ir.buses.iter().find(|b| b.id == bus_id) else {
            continue;
        };
        let body = match BusKind::parse(&bus.kind) {
            Some(BusKind::GpioOut) => format!("__mf.gpioWrite({bus_id}, arg ? 1 : 0);"),
            Some(BusKind::RmtLed) => {
                let count = bus
                    .params
                    .get("ledCount")
                    .or_else(|| bus.params.get("count"))
                    .and_then(|v| v.as_u64())
                    .unwrap_or(1);
                format!(
                    "var n = {}, px = new Uint8Array(n), i; for (i = 0; i < n; i++) px[i] = arg ? 255 : 0; __mf.rmtWriteLeds({bus_id}, px);",
                    count * 3
                )
            }
            _ => continue,
        };
        next_handler = next_handler
            .checked_add(1)
            .ok_or_else(|| JsError::InvalidIr("too many handlers".into()))?;
        out.push(OutputBinding {
            endpoint_slug: ep.slug.clone(),
            bus_id,
            body,
            route: RouteEntry {
                source_id: ep.local_id,
                source_kind: SourceKind::MatterAttr,
                cluster,
                handler_id: next_handler,
                param: 0x0000,
            },
        });
    }
    Ok(out)
}

fn js_string(s: &str) -> String {
    serde_json::to_string(s).unwrap()
}

/// Generate the device runtime from a validated IR. `resolver` is the native
/// [`ModuleResolver`](crate::ModuleResolver) or, in the browser, [`MemoryModules`](crate::MemoryModules);
/// both produce the identical ES5 runtime for the same module sources.
pub fn generate_runtime(
    ir: &DeviceBuildIR,
    resolver: &dyn ModuleSource,
) -> Result<GeneratedRuntime, JsError> {
    ir.validate()?;

    // 1. Lambda isolation check: every free variable must be a device global.
    let allowed: BTreeSet<&str> = DEVICE_GLOBALS.iter().copied().collect();
    let mut lambdas = Vec::with_capacity(ir.lambdas.len());
    let mut problems = Vec::new();
    for l in &ir.lambdas {
        let label = l.describe();
        let analysis = analyze_lambda(&l.source, &label)?;
        let bad: Vec<String> = analysis
            .free_vars
            .iter()
            .filter(|v| !allowed.contains(v.as_str()))
            .cloned()
            .collect();
        if !bad.is_empty() {
            let env_keys: Vec<&str> = l.env.keys().map(String::as_str).collect();
            let first = &bad[0];
            problems.push(format!(
                "{label} references {} — not declared inside the lambda and not passed via its env bag \
                 (env keys: [{}]). Device lambdas run isolated in strict mode on the ESP32; capture values \
                 explicitly, e.g. `onClick({{ {first} }}, (ctx, env) => … env.{first} …)`.\n    source: {}",
                bad.iter().map(|v| format!("`{v}`")).collect::<Vec<_>>().join(", "),
                env_keys.join(", "),
                l.source.lines().next().unwrap_or_default()
            ));
        }
        lambdas.push((l, analysis.expr_source));
    }
    if !problems.is_empty() {
        return Err(JsError::Isolation(problems.join("\n")));
    }

    // 2. Bundle device modules.
    let mut bundler = Bundler {
        resolver,
        index: BTreeMap::new(),
        files: Vec::new(),
    };
    let mut module_entries = Vec::new();
    for m in &ir.device_modules {
        let id = match m.resolved_path.as_deref().filter(|p| !p.is_empty()) {
            Some(p) => {
                let id = ModuleId::from_name(p);
                if resolver.contains(&id) {
                    id
                } else {
                    resolver.resolve(None, &m.specifier)?
                }
            }
            None => resolver.resolve(None, &m.specifier)?,
        };
        let file_idx = bundler.add(id)?;
        module_entries.push((m, file_idx));
    }

    let runtime_id = resolver.resolve(None, RUNTIME_SPECIFIER)?;
    let runtime_idx = bundler.add(runtime_id)?;

    // 3. Compose the script.
    let mut s = String::from(REGISTRY_PRELUDE);
    let bundled_modules: Vec<String> = bundler
        .files
        .iter()
        .flatten()
        .map(|f| f.id.display())
        .collect();
    for (i, f) in bundler.files.iter().enumerate() {
        let f = f.as_ref().expect("bundled");
        let deps: Vec<String> = f
            .deps
            .iter()
            .map(|(k, v)| format!("{}: {v}", js_string(k)))
            .collect();
        let _ = writeln!(
            s,
            "// module {}: {}",
            i + 1,
            f.id.display().replace('\n', " ")
        );
        let _ = writeln!(
            s,
            "__mf_def({}, {{ {} }}, function (module, exports, require) {{\n{}\n}});",
            i + 1,
            deps.join(", "),
            f.cjs
        );
    }

    let endpoints: Vec<serde_json::Value> = ir
        .endpoints
        .iter()
        .map(|e| serde_json::json!({ "localId": e.local_id, "deviceTypeId": e.device_type_id }))
        .collect();
    let buses: Vec<serde_json::Value> = ir
        .buses
        .iter()
        .map(|b| {
            let mut v = serde_json::json!({ "id": b.id, "kind": b.kind });
            if let Some(n) = b.params.get("ledCount").or_else(|| b.params.get("count")) {
                v["ledCount"] = n.clone();
            }
            v
        })
        .collect();
    let _ = writeln!(s, "var __mf_runtime = __mf_require({runtime_idx});");
    let _ = writeln!(
        s,
        "var __mf_rt = __mf_runtime.createRuntime(__mf, {}, {});",
        serde_json::to_string(&endpoints).unwrap(),
        serde_json::to_string(&buses).unwrap()
    );

    // Lambdas: each source is evaluated inside its own strict-mode IIFE; the isolation check above
    // guarantees it only references (ctx, env, arg), its own locals and device globals.
    s.push_str("var __mf_lambdas = [];\n");
    for (l, expr) in &lambdas {
        let env = serde_json::to_string(&l.env).unwrap();
        let _ = writeln!(s, "// {}", l.describe());
        let _ = writeln!(
            s,
            "__mf_lambdas.push({{ handlerId: {}, env: {env}, fn: (function () {{\n  \"use strict\";\n  return (\n{expr}\n  );\n}})() }});",
            l.handler_id
        );
    }

    // Implicit handlers: gpio_out and rmt_led `output` buses follow the OnOff attribute.
    let bindings = output_bindings(ir)?;
    for b in &bindings {
        let _ = writeln!(
            s,
            "// output binding: endpoint {} OnOff -> bus {}",
            b.endpoint_slug.replace('\n', " "),
            b.bus_id
        );
        let _ = writeln!(
            s,
            "__mf_lambdas.push({{ handlerId: {}, env: {{}}, fn: function (ctx, env, arg) {{ {} }} }});",
            b.route.handler_id, b.body
        );
    }
    let synthetic_routes = bindings.iter().map(|b| b.route).collect();

    s.push_str("var __mf_device_modules = [];\n");
    for (m, file_idx) in &module_entries {
        let config = serde_json::to_string(&m.config).unwrap();
        let _ = writeln!(
            s,
            "__mf_device_modules.push({{ id: {}, config: {config}, main: __mf_interop_default(__mf_require({file_idx})) }});",
            m.id
        );
    }
    s.push_str(
        "var __mf_dispatcher = __mf_runtime.createDispatcher(__mf_rt, __mf_lambdas, __mf_device_modules);\n\
         globalThis.__mf_init = __mf_dispatcher.init;\n\
         globalThis.__mf_dispatch = __mf_dispatcher.dispatch;\n",
    );

    let es5 = downlevel_to_es5(&s, "runtime.js", SourceLang::Js)?;
    Ok(GeneratedRuntime {
        source: s,
        es5,
        synthetic_routes,
        bundled_modules,
    })
}
