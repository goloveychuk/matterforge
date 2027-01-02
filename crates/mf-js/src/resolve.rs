//! Modules of a project on disk: its own files and `node_modules`, and the SDK in this binary.

use std::path::{Path, PathBuf};

use oxc_resolver::{ResolveOptions, Resolver};

use crate::modules::{load_sdk, resolve_sdk, ModuleId, ModuleSource};
use crate::transform::SourceLang;
use crate::JsError;

pub struct ModuleResolver {
    project_dir: PathBuf,
    oxc: Resolver,
}

impl ModuleResolver {
    pub fn new(project_dir: &Path) -> Self {
        let strings = |list: &[&str]| list.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let oxc = Resolver::new(ResolveOptions {
            extensions: strings(&[".ts", ".mts", ".tsx", ".js", ".mjs", ".cjs", ".json"]),
            extension_alias: vec![
                (".js".into(), strings(&[".ts", ".tsx", ".js"])),
                (".mjs".into(), strings(&[".mts", ".mjs"])),
            ],
            condition_names: strings(&["matterforge", "import", "module", "default"]),
            main_fields: strings(&["module", "main"]),
            ..ResolveOptions::default()
        });
        Self {
            project_dir: project_dir.into(),
            oxc,
        }
    }
}

impl ModuleSource for ModuleResolver {
    fn resolve(&self, importer: Option<&ModuleId>, spec: &str) -> Result<ModuleId, JsError> {
        if let Some(found) = resolve_sdk(importer, spec) {
            return found;
        }
        let dir = match importer {
            Some(ModuleId::File(path)) => path.parent().unwrap_or(&self.project_dir),
            _ => &self.project_dir,
        };
        let found = self.oxc.resolve(dir, spec).map_err(|e| {
            let from = importer.map_or_else(|| dir.display().to_string(), ModuleId::name);
            JsError::Other(format!("cannot resolve `{spec}` from {from}: {e}"))
        })?;
        Ok(ModuleId::File(found.into_path_buf()))
    }

    fn load(&self, id: &ModuleId) -> Result<(String, SourceLang), JsError> {
        let path = match id {
            ModuleId::Sdk(path) => return load_sdk(path),
            ModuleId::File(path) => path,
        };
        let src = std::fs::read_to_string(path)
            .map_err(|e| JsError::Other(format!("cannot read {}: {e}", path.display())))?;
        let name = path.to_string_lossy();
        if name.ends_with(".json") {
            return Ok((format!("export default {};\n", src.trim()), SourceLang::Js));
        }
        if name.ends_with(".cjs") {
            return Ok((wrap_cjs(&src), SourceLang::Js));
        }
        Ok((src, SourceLang::from_path(&name)))
    }
}

/// Minimal CommonJS → ESM shim for dependency-free `.cjs` files.
fn wrap_cjs(src: &str) -> String {
    format!(
        "const module = {{ exports: {{}} }};\n(function (module, exports) {{\n{src}\n}})(module, module.exports);\nexport default module.exports;\n"
    )
}
