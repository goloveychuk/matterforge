//! Module resolution shared by the host loader (rquickjs) and the device bundler:
//! `oxc_resolver` for files / `node_modules`, on-disk `packages/` for built-ins, and embedded
//! virtual modules as the final fallback.

use std::path::{Path, PathBuf};

use oxc_resolver::{ResolveOptions, Resolver};

use crate::transform::SourceLang;
use crate::JsError;

pub const VIRTUAL_PREFIX: &str = "mf-virtual:";

/// Where built-in modules (`@matterforge/sdk`, `@matterforge/drivers/*`, `@matter/model`) come from.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SdkSource {
    /// On-disk `packages/` (or `node_modules`) when present, else the embedded copies.
    #[default]
    Auto,
    /// Always the embedded copies (hermetic; used by tests).
    Embedded,
}

const EMBEDDED: &[(&str, &str, SourceLang)] = &[
    (
        "@matterforge/sdk",
        include_str!("js/sdk.js"),
        SourceLang::Js,
    ),
    (
        "@matterforge/sdk/runtime",
        include_str!("js/runtime.device.js"),
        SourceLang::Js,
    ),
    ("mf:model", include_str!("js/model.js"), SourceLang::Js),
    ("@matter/model", include_str!("js/model.js"), SourceLang::Js),
    (
        "@matterforge/drivers/bme280",
        include_str!("js/drivers/bme280.js"),
        SourceLang::Js,
    ),
    (
        "@matterforge/drivers/bme280/device",
        include_str!("js/drivers/bme280.device.ts"),
        SourceLang::Ts,
    ),
];

pub(crate) const PRELUDE: &str = include_str!("js/prelude.js");

/// Name of the optional prebuilt `@matter/model` bundle inside `packages/sdk/dist/`.
pub const MATTER_MODEL_BUNDLE: &str = "matter-model.bundle.js";

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ModuleId {
    File(PathBuf),
    Virtual(String),
}

impl ModuleId {
    /// Module name as seen by rquickjs (absolute path or `mf-virtual:<spec>`).
    pub fn to_name(&self) -> String {
        match self {
            ModuleId::File(p) => p.to_string_lossy().into_owned(),
            ModuleId::Virtual(s) => format!("{VIRTUAL_PREFIX}{s}"),
        }
    }

    pub fn from_name(name: &str) -> Self {
        match name.strip_prefix(VIRTUAL_PREFIX) {
            Some(v) => ModuleId::Virtual(v.to_string()),
            None => ModuleId::File(PathBuf::from(name)),
        }
    }

    pub fn display(&self) -> String {
        match self {
            ModuleId::File(p) => p.display().to_string(),
            ModuleId::Virtual(s) => format!("<embedded {s}>"),
        }
    }
}

fn is_builtin(spec: &str) -> bool {
    spec == "@matterforge/sdk"
        || spec.starts_with("@matterforge/sdk/")
        || spec.starts_with("@matterforge/drivers/")
        || spec == "@matter/model"
        || spec == "mf:model"
}

/// Walk up from `start` looking for a MatterForge `packages/sdk`.
pub fn find_packages_dir(start: &Path) -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("MATTERFORGE_PACKAGES") {
        return Some(PathBuf::from(p));
    }
    start
        .ancestors()
        .map(|a| a.join("packages"))
        .find(|p| p.join("sdk/package.json").is_file() || p.join("sdk/src").is_dir())
}

pub struct ModuleResolver {
    project_dir: PathBuf,
    source: SdkSource,
    packages_dir: Option<PathBuf>,
    oxc: Resolver,
}

impl ModuleResolver {
    pub fn new(project_dir: &Path, source: SdkSource) -> Self {
        let packages_dir = match source {
            SdkSource::Auto => find_packages_dir(project_dir),
            SdkSource::Embedded => None,
        };
        let oxc = Resolver::new(ResolveOptions {
            extensions: [".ts", ".mts", ".tsx", ".js", ".mjs", ".cjs", ".json"]
                .map(String::from)
                .to_vec(),
            extension_alias: vec![
                (
                    ".js".into(),
                    vec![".ts".into(), ".tsx".into(), ".js".into()],
                ),
                (".mjs".into(), vec![".mts".into(), ".mjs".into()]),
            ],
            condition_names: ["matterforge", "import", "module", "default"]
                .map(String::from)
                .to_vec(),
            main_fields: ["module", "main"].map(String::from).to_vec(),
            allow_package_exports_in_directory_resolve: true,
            ..ResolveOptions::default()
        });
        Self {
            project_dir: project_dir.to_path_buf(),
            source,
            packages_dir,
            oxc,
        }
    }

    pub fn project_dir(&self) -> &Path {
        &self.project_dir
    }

    pub fn packages_dir(&self) -> Option<&Path> {
        self.packages_dir.as_deref()
    }

    fn base_dir(&self, importer: Option<&ModuleId>) -> PathBuf {
        match importer {
            Some(ModuleId::File(p)) => p
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_else(|| self.project_dir.clone()),
            _ => self.project_dir.clone(),
        }
    }

    fn oxc_resolve(&self, dir: &Path, spec: &str) -> Result<PathBuf, String> {
        self.oxc
            .resolve(dir, spec)
            .map(|r| r.into_path_buf())
            .map_err(|e| e.to_string())
    }

    /// Built-ins found in an on-disk `packages/` checkout.
    fn resolve_on_disk(&self, spec: &str) -> Option<ModuleId> {
        let pkgs = self.packages_dir.as_ref()?;
        if spec == "@matter/model" {
            let bundle = pkgs.join("sdk/dist").join(MATTER_MODEL_BUNDLE);
            return bundle.is_file().then_some(ModuleId::File(bundle));
        }
        let (pkg_dirs, sub) = if let Some(rest) = spec.strip_prefix("@matterforge/sdk") {
            (
                vec![pkgs.join("sdk")],
                rest.trim_start_matches('/').to_string(),
            )
        } else {
            let rest = spec.strip_prefix("@matterforge/drivers/")?;
            let (name, sub) = rest.split_once('/').unwrap_or((rest, ""));
            (
                vec![
                    pkgs.join("drivers").join(name),
                    pkgs.join(format!("driver-{name}")),
                ],
                sub.to_string(),
            )
        };
        for dir in pkg_dirs.into_iter().filter(|d| d.is_dir()) {
            // Package self-reference honours the package's own `exports` map.
            if let Ok(p) = self.oxc_resolve(&dir, spec) {
                return Some(ModuleId::File(p));
            }
            let stem = if sub.is_empty() {
                "index".to_string()
            } else {
                sub.clone()
            };
            let mut candidates = vec![
                dir.join("src").join(format!("{stem}.ts")),
                dir.join("src").join(&stem).join("index.ts"),
                dir.join("src").join(format!("{stem}.device.ts")),
            ];
            if !sub.is_empty() {
                candidates.push(dir.join(format!("{sub}.ts")));
            }
            if let Some(p) = candidates.into_iter().find(|p| p.is_file()) {
                return Some(ModuleId::File(p));
            }
            let rel = if sub.is_empty() {
                ".".to_string()
            } else {
                format!("./{sub}")
            };
            if let Ok(p) = self.oxc_resolve(&dir, &rel) {
                return Some(ModuleId::File(p));
            }
        }
        None
    }

    pub fn resolve(&self, importer: Option<&ModuleId>, spec: &str) -> Result<ModuleId, JsError> {
        if let Some(v) = spec.strip_prefix(VIRTUAL_PREFIX) {
            return Ok(ModuleId::Virtual(v.to_string()));
        }
        let builtin = is_builtin(spec);
        if builtin && (self.source == SdkSource::Embedded || spec == "mf:model") {
            return embedded(spec)
                .map(|_| ModuleId::Virtual(spec.to_string()))
                .ok_or_else(|| missing_builtin(spec));
        }
        if builtin {
            if let Some(id) = self.resolve_on_disk(spec) {
                return Ok(id);
            }
        }
        let dir = self.base_dir(importer);
        match self.oxc_resolve(&dir, spec) {
            Ok(p) => Ok(ModuleId::File(p)),
            Err(_) if builtin && embedded(spec).is_some() => {
                Ok(ModuleId::Virtual(spec.to_string()))
            }
            Err(_) if builtin => Err(missing_builtin(spec)),
            Err(e) => Err(JsError::Other(format!(
                "cannot resolve `{spec}` from {}: {e}",
                importer
                    .map(ModuleId::display)
                    .unwrap_or_else(|| self.project_dir.display().to_string())
            ))),
        }
    }

    /// Source text + language for a module.
    pub fn load(&self, id: &ModuleId) -> Result<(String, SourceLang), JsError> {
        match id {
            ModuleId::Virtual(spec) => embedded(spec)
                .map(|(src, lang)| (src.to_string(), lang))
                .ok_or_else(|| missing_builtin(spec)),
            ModuleId::File(p) => {
                let src = std::fs::read_to_string(p)
                    .map_err(|e| JsError::Other(format!("cannot read {}: {e}", p.display())))?;
                let name = p.to_string_lossy();
                if name.ends_with(".json") {
                    return Ok((format!("export default {};\n", src.trim()), SourceLang::Js));
                }
                if name.ends_with(".cjs") {
                    return Ok((wrap_cjs(&src), SourceLang::Js));
                }
                Ok((src, SourceLang::from_path(&name)))
            }
        }
    }
}

fn embedded(spec: &str) -> Option<(&'static str, SourceLang)> {
    EMBEDDED
        .iter()
        .find(|(n, _, _)| *n == spec)
        .map(|(_, s, l)| (*s, *l))
}

fn missing_builtin(spec: &str) -> JsError {
    let known: Vec<&str> = EMBEDDED
        .iter()
        .map(|(n, _, _)| *n)
        .filter(|n| !n.starts_with("mf:"))
        .collect();
    JsError::Other(format!(
        "built-in module `{spec}` not found on disk (packages/ or node_modules) and not embedded (embedded: {})",
        known.join(", ")
    ))
}

/// Minimal CommonJS → ESM shim for dependency-free `.cjs` files.
fn wrap_cjs(src: &str) -> String {
    format!(
        "const module = {{ exports: {{}} }};\n(function (module, exports) {{\n{src}\n}})(module, module.exports);\nexport default module.exports;\n"
    )
}
