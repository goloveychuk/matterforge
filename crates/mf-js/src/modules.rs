//! Where the modules come from that `device.ts` and the device runtime are made of. `@matterforge/sdk` is part of this
//! binary, so a build always has the SDK that its firmware was made for. Everything else is the project's.

use std::path::{Component, Path, PathBuf};

use crate::transform::SourceLang;
use crate::JsError;

/// Files of `packages/sdk` by their path there, from build.rs.
static SDK_FILES: &[(&str, &str)] = include!(concat!(env!("OUT_DIR"), "/sdk_files.rs"));

pub const SDK: &str = "@matterforge/sdk";

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ModuleId {
    File(PathBuf),
    /// A file of [`SDK`], by its path in the package.
    Sdk(&'static str),
}

impl ModuleId {
    /// An absolute path, or `@matterforge/sdk/src/…`.
    pub fn name(&self) -> String {
        match self {
            ModuleId::File(path) => path.to_string_lossy().into_owned(),
            ModuleId::Sdk(path) => format!("{SDK}/{path}"),
        }
    }

    /// The opposite of [`Self::name`].
    pub fn from_name(name: &str) -> Self {
        let sdk = name.strip_prefix(SDK).and_then(|p| p.strip_prefix('/'));
        match sdk.and_then(sdk_entry) {
            Some((path, _)) => ModuleId::Sdk(path),
            None => ModuleId::File(name.into()),
        }
    }
}

/// Where the device bundler gets module sources from.
pub trait ModuleSource {
    /// Resolve `spec` imported from `importer` (`None` = the project root).
    fn resolve(&self, importer: Option<&ModuleId>, spec: &str) -> Result<ModuleId, JsError>;
    /// Source text + language of a resolved module.
    fn load(&self, id: &ModuleId) -> Result<(String, SourceLang), JsError>;
}

/// Only [`SDK`]: for the web page, where a device is one file.
pub struct SdkModules;

impl ModuleSource for SdkModules {
    fn resolve(&self, importer: Option<&ModuleId>, spec: &str) -> Result<ModuleId, JsError> {
        resolve_sdk(importer, spec).unwrap_or_else(|| {
            Err(JsError::Other(format!(
                "`{spec}` is not part of {SDK}, and the web page has nothing else"
            )))
        })
    }

    fn load(&self, id: &ModuleId) -> Result<(String, SourceLang), JsError> {
        match id {
            ModuleId::Sdk(path) => load_sdk(path),
            ModuleId::File(path) => Err(JsError::Other(format!("no file {}", path.display()))),
        }
    }
}

fn sdk_entry(path: &str) -> Option<(&'static str, &'static str)> {
    SDK_FILES.iter().find(|(name, _)| *name == path).copied()
}

/// The text of a file of `packages/sdk`.
pub fn sdk_file(path: &str) -> Option<&'static str> {
    sdk_entry(path).map(|(_, text)| text)
}

pub(crate) fn load_sdk(path: &str) -> Result<(String, SourceLang), JsError> {
    let text = sdk_file(path).ok_or_else(|| JsError::Other(format!("no {path} in {SDK}")))?;
    Ok((text.into(), SourceLang::from_path(path)))
}

/// Imports of [`SDK`], by the `exports` in its package.json, and those between its files. `None`: of something else.
pub(crate) fn resolve_sdk(
    importer: Option<&ModuleId>,
    spec: &str,
) -> Option<Result<ModuleId, JsError>> {
    let path = match (importer, spec.strip_prefix(SDK)) {
        (_, Some("")) => "src/index.ts".into(),
        (_, Some(sub)) if sub.starts_with('/') => format!("src{sub}.ts"),
        (Some(ModuleId::Sdk(from)), _) if spec.starts_with('.') => {
            let path = normalize(&Path::new(from).with_file_name("").join(spec));
            path.to_string_lossy().into_owned()
        }
        _ if spec.starts_with("@matterforge/") => String::new(),
        _ => return None,
    };
    Some(match sdk_entry(&path) {
        Some((path, _)) => Ok(ModuleId::Sdk(path)),
        None => Err(JsError::Other(format!(
            "there is no `{spec}`: everything is in \"{SDK}\", the drivers too"
        ))),
    })
}

/// `a/./b/../c` → `a/c`.
fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn imports_of_the_sdk_follow_its_package_json() {
        let package = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packages/sdk/package.json");
        let package: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(package).unwrap()).unwrap();
        assert_eq!(
            package["exports"],
            serde_json::json!({ ".": "./src/index.ts", "./*": "./src/*.ts" })
        );

        let bme280 = ModuleId::Sdk("src/drivers/bme280.device.ts");
        let found = SdkModules
            .resolve(None, "@matterforge/sdk/drivers/bme280.device")
            .unwrap();
        assert_eq!(found, bme280);
        assert_eq!(ModuleId::from_name(&bme280.name()), bme280);
        let runtime = SdkModules.resolve(Some(&bme280), "../runtime.device.ts");
        assert_eq!(runtime.unwrap(), ModuleId::Sdk("src/runtime.device.ts"));

        let old = SdkModules.resolve(None, "@matterforge/driver-bme280");
        assert!(old.unwrap_err().to_string().contains("the drivers too"));
        assert!(SdkModules.resolve(None, "./fan.device.ts").is_err());
    }
}
