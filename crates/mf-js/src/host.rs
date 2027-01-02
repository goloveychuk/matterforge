//! Host builder evaluator: runs `device.ts` (and the SDK / npm modules it imports) inside
//! `rquickjs` (QuickJS-NG) and deserializes the `export default` DeviceBuildIR.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use rquickjs::loader::{ImportAttributes, Loader, Resolver};
use rquickjs::{Context, Ctx, Function, Module, Object, Promise, Runtime, Value};

use crate::ir::DeviceBuildIR;
use crate::modules::{ModuleId, ModuleSource, SDK};
use crate::resolve::ModuleResolver;
use crate::transform::{strip_typescript, SourceLang};
use crate::JsError;

/// What QuickJS lacks for the SDK and its Matter model.
const PRELUDE: &str = include_str!("prelude.js");

/// Much more than any device takes: an endless loop must not hang a server.
const TIME_LIMIT: Duration = Duration::from_secs(30);

/// Output of evaluating `device.ts` on the host.
#[derive(Debug, Clone)]
pub struct HostEvaluation {
    pub ir: DeviceBuildIR,
    /// The raw JSON produced by `JSON.stringify(default export)`.
    pub ir_json: String,
    /// Build warnings of the SDK (`getBuildWarnings`): strapping, USB and console pins, lowered I2C clocks, …
    pub warnings: Vec<String>,
    /// `console.*` output captured from device.ts / SDK code.
    pub console: Vec<String>,
    /// The name of every module loaded while evaluating.
    pub modules: Vec<String>,
}

struct Shared {
    resolver: ModuleResolver,
    loaded: RefCell<Vec<String>>,
    last_error: RefCell<Option<JsError>>,
}

struct HostResolver(Rc<Shared>);
struct HostLoader(Rc<Shared>);

impl Resolver for HostResolver {
    fn resolve<'js>(
        &mut self,
        _ctx: &Ctx<'js>,
        base: &str,
        name: &str,
        _attrs: Option<ImportAttributes<'js>>,
    ) -> rquickjs::Result<String> {
        if base.is_empty() && Path::new(name).is_absolute() {
            return Ok(name.to_string());
        }
        let importer = (!base.is_empty()).then(|| ModuleId::from_name(base));
        match self.0.resolver.resolve(importer.as_ref(), name) {
            Ok(id) => Ok(id.name()),
            Err(e) => {
                let msg = e.to_string();
                self.0.last_error.borrow_mut().replace(e);
                Err(rquickjs::Error::new_resolving_message(base, name, msg))
            }
        }
    }
}

impl Loader for HostLoader {
    fn load<'js>(
        &mut self,
        ctx: &Ctx<'js>,
        name: &str,
        _attrs: Option<ImportAttributes<'js>>,
    ) -> rquickjs::Result<Module<'js>> {
        let id = ModuleId::from_name(name);
        let result = self.0.resolver.load(&id).and_then(|(src, lang)| {
            if lang == SourceLang::Ts {
                strip_typescript(&src, &id.name(), lang)
            } else {
                Ok(src)
            }
        });
        match result {
            Ok(src) => {
                self.0.loaded.borrow_mut().push(id.name());
                Module::declare(ctx.clone(), name, src)
            }
            Err(e) => {
                let msg = e.to_string();
                self.0.last_error.borrow_mut().replace(e);
                Err(rquickjs::Error::new_loading_message(name, msg))
            }
        }
    }
}

fn describe_exception(ctx: &Ctx<'_>, err: rquickjs::Error) -> String {
    if !err.is_exception() {
        return err.to_string();
    }
    let exc: Value = ctx.catch();
    if let Some(obj) = exc.as_object() {
        let name: Option<String> = obj.get("name").ok();
        let message: Option<String> = obj.get("message").ok();
        let stack: Option<String> = obj.get("stack").ok();
        let mut out = match (name, message) {
            (Some(n), Some(m)) => format!("{n}: {m}"),
            (None, Some(m)) => m,
            _ => ctx
                .json_stringify(exc.clone())
                .ok()
                .flatten()
                .and_then(|s| s.to_string().ok())
                .unwrap_or_default(),
        };
        if let Some(stack) = stack.filter(|s| !s.trim().is_empty()) {
            out.push('\n');
            out.push_str(stack.trim_end());
        }
        return out;
    }
    exc.as_string()
        .and_then(|s| s.to_string().ok())
        .unwrap_or_else(|| format!("{exc:?}"))
}

/// What `getBuildWarnings` of the SDK says about `ir`, the default export.
fn build_warnings<'js>(ctx: &Ctx<'js>, ir: Value<'js>) -> rquickjs::Result<Vec<String>> {
    let sdk: Object = Module::import(ctx, SDK)?.finish()?;
    sdk.get::<_, Function>("getBuildWarnings")?.call((ir,))
}

/// Evaluate `device_ts` and return its validated DeviceBuildIR.
pub fn evaluate_device(device_ts: &Path) -> Result<HostEvaluation, JsError> {
    let device_ts = std::fs::canonicalize(device_ts)
        .map_err(|e| JsError::Other(format!("cannot open {}: {e}", device_ts.display())))?;
    let project_dir = device_ts
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    let shared = Rc::new(Shared {
        resolver: ModuleResolver::new(&project_dir),
        loaded: RefCell::new(Vec::new()),
        last_error: RefCell::new(None),
    });

    let rt = Runtime::new().map_err(|e| JsError::Other(format!("rquickjs runtime: {e}")))?;
    rt.set_memory_limit(512 << 20);
    let start = Instant::now();
    rt.set_interrupt_handler(Some(Box::new(move || start.elapsed() > TIME_LIMIT)));
    rt.set_max_stack_size(4 << 20);
    rt.set_loader(HostResolver(shared.clone()), HostLoader(shared.clone()));
    let ctx = Context::full(&rt).map_err(|e| JsError::Other(format!("rquickjs context: {e}")))?;
    let console: Rc<RefCell<Vec<String>>> = Rc::default();

    let result = ctx.with(|ctx| -> Result<(String, Vec<String>), JsError> {
        let fail = |ctx: &Ctx<'_>, e: rquickjs::Error, what: &str| -> JsError {
            if let Some(err) = shared.last_error.borrow_mut().take() {
                return err;
            }
            JsError::Host(format!("{what}: {}", describe_exception(ctx, e)))
        };
        let g = ctx.globals();
        let log_sink = console.clone();
        let host_log = Function::new(ctx.clone(), move |level: String, msg: String| {
            log_sink.borrow_mut().push(format!("[{level}] {msg}"));
        })
        .map_err(|e| fail(&ctx, e, "host setup"))?;
        g.set("__mf_host_log", host_log)
            .map_err(|e| fail(&ctx, e, "host setup"))?;
        ctx.eval::<(), _>(PRELUDE)
            .map_err(|e| fail(&ctx, e, "prelude"))?;

        let name = device_ts.to_string_lossy().into_owned();
        let promise = Module::import(&ctx, name.clone()).map_err(|e| fail(&ctx, e, &name))?;
        let ns: Object = promise.finish().map_err(|e| fail(&ctx, e, &name))?;
        let mut default: Value = ns.get("default").map_err(|e| fail(&ctx, e, &name))?;
        if default.is_undefined() {
            return Err(JsError::Host(format!(
                "{name} has no `export default defineDevice(...)`"
            )));
        }
        if let Some(p) = default.as_promise() {
            let p: Promise = p.clone();
            default = p.finish().map_err(|e| fail(&ctx, e, &name))?;
        }
        let json = ctx
            .json_stringify(default.clone())
            .map_err(|e| fail(&ctx, e, "JSON.stringify(default export)"))?
            .ok_or_else(|| JsError::Host("default export is not JSON-serializable".into()))?;
        let json = json
            .to_string()
            .map_err(|e| fail(&ctx, e, "JSON.stringify(default export)"))?;
        let warnings =
            build_warnings(&ctx, default).map_err(|e| fail(&ctx, e, "getBuildWarnings"))?;
        Ok((json, warnings))
    });
    let (ir_json, warnings) = result?;
    let ir: DeviceBuildIR = serde_json::from_str(&ir_json).map_err(|e| {
        JsError::InvalidIr(format!(
            "default export of {} is not a DeviceBuildIR: {e}",
            device_ts.display()
        ))
    })?;
    ir.validate()?;
    let console = console.borrow().clone();
    let modules = shared.loaded.borrow().clone();
    Ok(HostEvaluation {
        ir,
        ir_json,
        warnings,
        console,
        modules,
    })
}
