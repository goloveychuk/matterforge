//! MatterForge JS toolchain: host `device.ts` evaluation (rquickjs + oxc_resolver + swc),
//! device runtime generation (TS/ES2022 → strict ES5 via swc) and the `bellard/mquickjs`
//! 32-bit bytecode compiler.
//!
//! The IR, module bundling, ES5 downleveling and codegen are pure Rust and always available (they
//! also build for `wasm32-unknown-unknown`, see `mf-wasm`). The `host` feature (default) adds the
//! rquickjs `device.ts` evaluator, the oxc/disk module resolver and the C mquickjs compiler.

mod codegen;
#[cfg(feature = "host")]
mod host;
mod ir;
mod modules;
#[cfg(feature = "host")]
mod mqjs;
#[cfg(feature = "host")]
mod resolve;
mod transform;

#[cfg(feature = "host")]
use std::path::{Path, PathBuf};

pub use codegen::{generate_runtime, output_bindings, GeneratedRuntime, OutputBinding};
#[cfg(feature = "host")]
pub use host::{evaluate_device, HostEvaluation};
pub use ir::{Bus, DeviceBuildIR};
pub use modules::{sdk_file, ModuleId, ModuleSource, SdkModules};
#[cfg(feature = "host")]
pub use mqjs::{compile_es5_to_bytecode32, eval_on_host, Bytecode32, CompileError};
#[cfg(feature = "host")]
pub use resolve::ModuleResolver;

use mf_bundle::LogicBundle;

#[derive(Debug, thiserror::Error)]
pub enum JsError {
    #[error("{file}:{line}:{col}: {message}")]
    Syntax {
        file: String,
        line: usize,
        col: usize,
        message: String,
    },
    #[error("{label}: {message}")]
    Lambda { label: String, message: String },
    #[error("isolation check failed:\n{0}")]
    Isolation(String),
    #[error("invalid DeviceBuildIR: {0}")]
    InvalidIr(String),
    #[error("device.ts evaluation failed: {0}")]
    Host(String),
    #[cfg(feature = "host")]
    #[error(transparent)]
    Compile(#[from] CompileError),
    #[error("{0}")]
    Other(String),
}

/// The content of `logic.lbc`.
pub fn logic_bundle_for_ir(
    ir: &DeviceBuildIR,
    bytecode: Vec<u8>,
    bundle_seq: u64,
    mquickjs_bc_version: u16,
) -> Result<LogicBundle, JsError> {
    ir.validate()?;
    let synthetic: Vec<_> = output_bindings(ir)?.into_iter().map(|b| b.route).collect();
    Ok(LogicBundle {
        bundle_seq,
        mquickjs_bc_version,
        config: ir.config_section()?,
        routes: ir.routes_section(&synthetic),
        bytecode,
    })
}

/// Everything `matterforge check` produces.
#[cfg(feature = "host")]
#[derive(Debug, Clone)]
pub struct CheckOutput {
    pub project_dir: PathBuf,
    pub out_dir: PathBuf,
    pub host: HostEvaluation,
    pub runtime: GeneratedRuntime,
    pub bytecode: Bytecode32,
}

#[cfg(feature = "host")]
impl CheckOutput {
    pub fn ir(&self) -> &DeviceBuildIR {
        &self.host.ir
    }
}

/// Host-side smoke test of the generated ES5 runtime under real (64-bit host) MicroQuickJS:
/// the script must evaluate and define `__mf_init` / `__mf_dispatch`.
#[cfg(feature = "host")]
pub fn smoke_test_runtime(es5: &str) -> Result<(), JsError> {
    let probe =
        format!("{es5}\n;typeof globalThis.__mf_init + ',' + typeof globalThis.__mf_dispatch");
    let out = eval_on_host(&probe).map_err(|e| {
        JsError::Other(format!(
            "generated runtime failed to load in MicroQuickJS: {}",
            e.message
        ))
    })?;
    if out != "function,function" {
        return Err(JsError::Other(format!(
            "generated runtime does not define __mf_init/__mf_dispatch ({out})"
        )));
    }
    Ok(())
}

/// Evaluate `device.ts`, generate `runtime.es5.js` and compile it to 32-bit bytecode. Leaves the results of these steps in
/// `out_dir` (default `<project>/.matterforge/build`).
#[cfg(feature = "host")]
pub fn check_device(device_ts: &Path, out_dir: Option<&Path>) -> Result<CheckOutput, JsError> {
    let host = evaluate_device(device_ts)?;
    let device_ts = std::fs::canonicalize(device_ts).map_err(|e| JsError::Other(e.to_string()))?;
    let project_dir = device_ts
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    let out_dir = match out_dir {
        Some(dir) => dir.to_path_buf(),
        None => project_dir.join(".matterforge").join("build"),
    };
    let write = |name: &str, data: &[u8]| {
        let path = out_dir.join(name);
        std::fs::write(&path, data).map_err(|e| JsError::Other(format!("{}: {e}", path.display())))
    };

    let resolver = ModuleResolver::new(&project_dir);
    let runtime = generate_runtime(&host.ir, &resolver)?;
    std::fs::create_dir_all(&out_dir)
        .map_err(|e| JsError::Other(format!("{}: {e}", out_dir.display())))?;
    write("ir.json", host.ir_json.as_bytes())?;
    write("runtime.es2022.js", runtime.source.as_bytes())?;
    write("runtime.es5.js", runtime.es5.as_bytes())?;
    smoke_test_runtime(&runtime.es5)?;
    let bytecode = compile_es5_to_bytecode32(&runtime.es5, "runtime.es5.js")?;
    write("runtime.mqjs32.bin", &bytecode.bytes)?;
    Ok(CheckOutput {
        project_dir,
        out_dir,
        host,
        runtime,
        bytecode,
    })
}
