//! MatterForge JS toolchain: host `device.ts` evaluation (rquickjs + oxc_resolver + swc),
//! device runtime generation (TS/ES2022 → strict ES5 via swc) and the embedded `bellard/mquickjs`
//! 32-bit bytecode compiler.

pub mod codegen;
pub mod host;
pub mod ir;
pub mod mqjs;
pub mod resolve;
pub mod transform;

use std::path::{Path, PathBuf};

pub use codegen::{generate_runtime, GeneratedRuntime};
pub use host::{evaluate_device, HostEvaluation};
pub use ir::DeviceBuildIR;
pub use mqjs::{compile_es5_to_bytecode32, eval_on_host, Bytecode32};
pub use resolve::{ModuleResolver, SdkSource};

use mf_bundle::{ConfigSection, LogicBundle, RoutesSection};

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
    #[error(transparent)]
    Compile(#[from] mqjs::CompileError),
    #[error("{0}")]
    Other(String),
}

/// Options for [`check_device`].
#[derive(Debug, Clone, Default)]
pub struct CheckOptions {
    pub sdk_source: SdkSource,
    /// Artifact directory (default `<project>/.matterforge/build`).
    pub out_dir: Option<PathBuf>,
    /// Skip writing `runtime.es5.js`, `ir.json`, … (pure in-memory check).
    pub no_write: bool,
}

/// Everything `matterforge check` produces.
#[derive(Debug, Clone)]
pub struct CheckOutput {
    pub project_dir: PathBuf,
    pub out_dir: PathBuf,
    pub host: HostEvaluation,
    pub runtime: GeneratedRuntime,
    pub bytecode: Bytecode32,
    pub config: ConfigSection,
    pub routes: RoutesSection,
    /// Deduplicated Matter cluster IDs (drives `device_manifest.o`).
    pub cluster_ids: Vec<u32>,
}

impl CheckOutput {
    pub fn ir(&self) -> &DeviceBuildIR {
        &self.host.ir
    }

    /// Assemble the (unsigned) `logic.lbc` content.
    pub fn logic_bundle(&self, bundle_seq: u64) -> LogicBundle {
        let mut b = LogicBundle::new(
            bundle_seq,
            self.ir().bridge,
            self.config.clone(),
            self.routes.clone(),
            self.bytecode.bytes.clone(),
        );
        b.mquickjs_bc_version = self.bytecode.version;
        b
    }
}

/// Host-side smoke test of the generated ES5 runtime under real (64-bit host) MicroQuickJS:
/// the script must evaluate and define `__mf_init` / `__mf_dispatch`.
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

/// Evaluate `device.ts`, validate the IR, generate `runtime.es5.js`, compile 32-bit bytecode and
/// derive the `logic.lbc` sections.
pub fn check_device(device_ts: &Path, opts: &CheckOptions) -> Result<CheckOutput, JsError> {
    let host = evaluate_device(device_ts, opts.sdk_source)?;
    let device_ts = std::fs::canonicalize(device_ts).map_err(|e| JsError::Other(e.to_string()))?;
    let project_dir = device_ts
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    let out_dir = opts
        .out_dir
        .clone()
        .unwrap_or_else(|| project_dir.join(".matterforge").join("build"));

    let resolver = ModuleResolver::new(&project_dir, opts.sdk_source);
    let runtime = generate_runtime(&host.ir, &resolver)?;
    if !opts.no_write {
        std::fs::create_dir_all(&out_dir)
            .map_err(|e| JsError::Other(format!("{}: {e}", out_dir.display())))?;
        let write = |name: &str, data: &[u8]| {
            std::fs::write(out_dir.join(name), data)
                .map_err(|e| JsError::Other(format!("{}: {e}", out_dir.join(name).display())))
        };
        write(
            "ir.json",
            serde_json::to_string_pretty(&host.ir).unwrap().as_bytes(),
        )?;
        write("runtime.es2022.js", runtime.source.as_bytes())?;
        write("runtime.es5.js", runtime.es5.as_bytes())?;
    }
    smoke_test_runtime(&runtime.es5)?;
    let bytecode = compile_es5_to_bytecode32(&runtime.es5, "runtime.es5.js")?;
    if !opts.no_write {
        std::fs::write(out_dir.join("runtime.mqjs32.bin"), &bytecode.bytes)
            .map_err(|e| JsError::Other(e.to_string()))?;
    }
    let config = host.ir.config_section()?;
    let routes = host.ir.routes_section(&runtime.synthetic_routes)?;
    let cluster_ids = host.ir.cluster_ids();
    Ok(CheckOutput {
        project_dir,
        out_dir,
        host,
        runtime,
        bytecode,
        config,
        routes,
        cluster_ids,
    })
}
