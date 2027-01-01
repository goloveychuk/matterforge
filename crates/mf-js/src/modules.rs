//! Module identities, the embedded built-in modules and the [`ModuleSource`] abstraction the
//! device bundler ([`crate::codegen`]) reads from: the native [`crate::ModuleResolver`]
//! (oxc_resolver + disk) or the in-memory [`MemoryModules`] used by the browser (`mf-wasm`).

use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};

use crate::transform::SourceLang;
use crate::JsError;

pub const VIRTUAL_PREFIX: &str = "mf-virtual:";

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

/// Where the device bundler gets module sources from.
pub trait ModuleSource {
    /// Resolve `spec` imported from `importer` (`None` = the project root).
    fn resolve(&self, importer: Option<&ModuleId>, spec: &str) -> Result<ModuleId, JsError>;
    /// Source text + language of a resolved module.
    fn load(&self, id: &ModuleId) -> Result<(String, SourceLang), JsError>;
    /// Whether an id recorded in the IR (`resolvedPath`) can be loaded as-is.
    fn contains(&self, id: &ModuleId) -> bool;
}

pub(crate) fn is_builtin(spec: &str) -> bool {
    spec == "@matterforge/sdk"
        || spec.starts_with("@matterforge/sdk/")
        || spec.starts_with("@matterforge/drivers/")
        || spec.starts_with("@matterforge/driver-")
        || spec == "@matter/model"
        || spec == "mf:model"
}

pub(crate) fn embedded(spec: &str) -> Option<(&'static str, SourceLang)> {
    EMBEDDED
        .iter()
        .find(|(n, _, _)| *n == spec)
        .map(|(_, s, l)| (*s, *l))
}

pub(crate) fn missing_builtin(spec: &str) -> JsError {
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

/// Source of an embedded virtual module.
pub(crate) fn load_virtual(spec: &str) -> Result<(String, SourceLang), JsError> {
    embedded(spec)
        .map(|(src, lang)| (src.to_string(), lang))
        .ok_or_else(|| missing_builtin(spec))
}

/// Apply the per-extension loading rules (`.json` default export, `.cjs` shim, TS vs JS).
pub(crate) fn file_source(name: &str, src: String) -> (String, SourceLang) {
    if name.ends_with(".json") {
        return (format!("export default {};\n", src.trim()), SourceLang::Js);
    }
    if name.ends_with(".cjs") {
        return (wrap_cjs(&src), SourceLang::Js);
    }
    (src, SourceLang::from_path(name))
}

/// Minimal CommonJS → ESM shim for dependency-free `.cjs` files.
fn wrap_cjs(src: &str) -> String {
    format!(
        "const module = {{ exports: {{}} }};\n(function (module, exports) {{\n{src}\n}})(module, module.exports);\nexport default module.exports;\n"
    )
}

/// Lexically normalize `a/./b/../c` (no filesystem access).
fn normalize(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push("..");
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

const EXTENSIONS: [&str; 7] = [".ts", ".mts", ".tsx", ".js", ".mjs", ".cjs", ".json"];

/// In-memory module tree (`path → source`), resolved with the same extension / index / built-in
/// rules as the native resolver. Used by the browser build, where there is no filesystem.
#[derive(Debug, Clone, Default)]
pub struct MemoryModules {
    files: BTreeMap<String, String>,
    /// Extra specifiers (e.g. `"./fan.device"`) naming a file in `files`.
    aliases: BTreeMap<String, String>,
    root: PathBuf,
}

impl MemoryModules {
    /// Empty tree whose project root (base for root-level relative imports) is `/`.
    pub fn new() -> Self {
        Self {
            files: BTreeMap::new(),
            aliases: BTreeMap::new(),
            root: PathBuf::from("/"),
        }
    }

    /// Set the project root used to resolve relative specifiers without an importer.
    pub fn with_root(mut self, root: impl Into<PathBuf>) -> Self {
        self.root = root.into();
        self
    }

    pub fn insert(&mut self, path: impl Into<String>, source: impl Into<String>) {
        let path = path.into();
        let key = normalize(Path::new(&path)).to_string_lossy().into_owned();
        self.files.insert(key, source.into());
    }

    /// `{ "/proj/fan.device.ts": "<source>", … }`, or `{ "<key>": { "path": "…", "source": "…" } }`
    /// where `<key>` (e.g. the import specifier) becomes an alias of `path`.
    pub fn from_json(json: &str) -> Result<Self, JsError> {
        #[derive(serde::Deserialize)]
        #[serde(untagged)]
        enum Entry {
            Source(String),
            File {
                path: Option<String>,
                source: String,
            },
        }
        let map: BTreeMap<String, Entry> = serde_json::from_str(json).map_err(|e| {
            JsError::Other(format!(
                "device modules must be a JSON object of path -> source (or {{ path, source }}): {e}"
            ))
        })?;
        let mut m = Self::new();
        for (key, entry) in map {
            match entry {
                Entry::Source(src) => m.insert(key, src),
                Entry::File { path, source } => {
                    let path = path.unwrap_or_else(|| key.clone());
                    let norm = normalize(Path::new(&path)).to_string_lossy().into_owned();
                    if norm != key {
                        m.aliases.insert(key, norm);
                    }
                    m.insert(path, source);
                }
            }
        }
        Ok(m)
    }

    /// Paths of all provided files.
    pub fn paths(&self) -> impl Iterator<Item = &str> {
        self.files.keys().map(String::as_str)
    }

    pub fn len(&self) -> usize {
        self.files.len()
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    fn has(&self, p: &Path) -> bool {
        self.files.contains_key(p.to_string_lossy().as_ref())
    }

    fn probe(&self, base: &Path) -> Option<PathBuf> {
        let base = normalize(base);
        let s = base.to_string_lossy().into_owned();
        let mut candidates = vec![base.clone()];
        // TS-style extension aliasing: `./x.js` may refer to `./x.ts`.
        for (ext, aliases) in [(".js", &[".ts", ".tsx"][..]), (".mjs", &[".mts"][..])] {
            if let Some(stem) = s.strip_suffix(ext) {
                candidates.extend(aliases.iter().map(|a| PathBuf::from(format!("{stem}{a}"))));
            }
        }
        candidates.extend(EXTENSIONS.iter().map(|e| PathBuf::from(format!("{s}{e}"))));
        candidates.extend(EXTENSIONS.iter().map(|e| base.join(format!("index{e}"))));
        candidates.into_iter().find(|c| self.has(c))
    }
}

impl ModuleSource for MemoryModules {
    fn resolve(&self, importer: Option<&ModuleId>, spec: &str) -> Result<ModuleId, JsError> {
        if let Some(v) = spec.strip_prefix(VIRTUAL_PREFIX) {
            return Ok(ModuleId::Virtual(v.to_string()));
        }
        if self.files.contains_key(spec) {
            return Ok(ModuleId::File(PathBuf::from(spec)));
        }
        if let Some(path) = self.aliases.get(spec) {
            return Ok(ModuleId::File(PathBuf::from(path)));
        }
        let found = if spec.starts_with("./") || spec.starts_with("../") || spec.starts_with('/') {
            let dir = match importer {
                Some(ModuleId::File(p)) => p.parent().map(Path::to_path_buf).unwrap_or_default(),
                _ => self.root.clone(),
            };
            self.probe(&dir.join(spec))
        } else if is_builtin(spec) {
            return embedded(spec)
                .map(|_| ModuleId::Virtual(spec.to_string()))
                .ok_or_else(|| missing_builtin(spec));
        } else {
            self.probe(&self.root.join("node_modules").join(spec))
        };
        found.map(ModuleId::File).ok_or_else(|| {
            JsError::Other(format!(
                "cannot resolve `{spec}` from {} (not among the {} in-memory modules)",
                importer
                    .map(ModuleId::display)
                    .unwrap_or_else(|| self.root.display().to_string()),
                self.files.len()
            ))
        })
    }

    fn load(&self, id: &ModuleId) -> Result<(String, SourceLang), JsError> {
        match id {
            ModuleId::Virtual(spec) => load_virtual(spec),
            ModuleId::File(p) => {
                let name = p.to_string_lossy();
                let src = self
                    .files
                    .get(name.as_ref())
                    .ok_or_else(|| JsError::Other(format!("module {name} was not provided")))?;
                Ok(file_source(&name, src.clone()))
            }
        }
    }

    fn contains(&self, id: &ModuleId) -> bool {
        match id {
            ModuleId::File(p) => self.has(p),
            ModuleId::Virtual(_) => true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_resolution_rules() {
        let mut m = MemoryModules::new().with_root("/proj");
        m.insert("/proj/fan.device.ts", "export default 1;");
        m.insert("/proj/lib/util.ts", "export const x = 1;");
        m.insert("/proj/lib/pins/index.ts", "export const p = 1;");
        m.insert("/proj/node_modules/tiny/index.js", "export default 2;");
        let fan = ModuleId::File("/proj/fan.device.ts".into());
        let file = |p: &str| ModuleId::File(PathBuf::from(p));

        assert_eq!(m.resolve(None, "./fan.device.ts").unwrap(), fan);
        assert_eq!(m.resolve(None, "./fan.device").unwrap(), fan);
        assert_eq!(
            m.resolve(Some(&fan), "./lib/util.js").unwrap(),
            file("/proj/lib/util.ts")
        );
        assert_eq!(
            m.resolve(Some(&file("/proj/lib/util.ts")), "./pins")
                .unwrap(),
            file("/proj/lib/pins/index.ts")
        );
        assert_eq!(
            m.resolve(Some(&file("/proj/lib/pins/index.ts")), "../../fan.device")
                .unwrap(),
            fan
        );
        assert_eq!(
            m.resolve(None, "tiny").unwrap(),
            file("/proj/node_modules/tiny/index.js")
        );
        assert_eq!(
            m.resolve(None, "@matterforge/sdk/runtime").unwrap(),
            ModuleId::Virtual("@matterforge/sdk/runtime".into())
        );
        assert!(m.resolve(None, "@matterforge/drivers/nope").is_err());
        assert!(m.resolve(Some(&fan), "./missing").is_err());
        assert!(m.contains(&fan) && !m.contains(&file("/elsewhere.ts")));
        assert_eq!(m.load(&fan).unwrap().1, SourceLang::Ts);

        let objs = MemoryModules::from_json(
            r#"{ "./fan.device": { "path": "/proj/./fan.device.ts", "source": "x" }, "/proj/b.js": "y" }"#,
        )
        .unwrap();
        assert_eq!(objs.resolve(None, "./fan.device").unwrap(), fan);
        assert_eq!(
            objs.paths().collect::<Vec<_>>(),
            ["/proj/b.js", "/proj/fan.device.ts"]
        );
    }
}
