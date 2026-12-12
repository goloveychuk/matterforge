//! `swc` passes: TypeScript stripping, ESM → registry-CommonJS for device modules,
//! ES2022 → strict ES5 downleveling, and free-variable (isolation) analysis.

use std::collections::BTreeSet;

use swc_core::common::{
    comments::SingleThreadedComments, sync::Lrc, FileName, Globals, Mark, SourceMap, Spanned,
    SyntaxContext, DUMMY_SP, GLOBALS,
};
use swc_core::ecma::ast::*;
use swc_core::ecma::codegen::{text_writer::JsWriter, Config as CodegenConfig, Emitter};
use swc_core::ecma::parser::{lexer::Lexer, EsSyntax, Parser, StringInput, Syntax, TsSyntax};
use swc_core::ecma::transforms::base::{
    fixer::fixer,
    helpers::{inject_helpers, Helpers, HELPERS},
    hygiene::hygiene,
    resolver,
};
use swc_core::ecma::transforms::compat;
use swc_core::ecma::transforms::typescript;
use swc_core::ecma::utils::{find_pat_ids, ExprFactory};
use swc_core::ecma::visit::{Visit, VisitWith};

use crate::JsError;

/// Globals available inside the device runtime (`shared/mquickjs/mf_stdlib.c` `js_global_object`).
pub const DEVICE_GLOBALS: &[&str] = &[
    "Object",
    "Function",
    "Number",
    "Boolean",
    "String",
    "Array",
    "Math",
    "Date",
    "JSON",
    "RegExp",
    "Error",
    "EvalError",
    "RangeError",
    "ReferenceError",
    "SyntaxError",
    "TypeError",
    "URIError",
    "InternalError",
    "ArrayBuffer",
    "Uint8ClampedArray",
    "Int8Array",
    "Uint8Array",
    "Int16Array",
    "Uint16Array",
    "Int32Array",
    "Uint32Array",
    "Float32Array",
    "Float64Array",
    "parseInt",
    "parseFloat",
    "eval",
    "isNaN",
    "isFinite",
    "Infinity",
    "NaN",
    "undefined",
    "globalThis",
    "console",
    "performance",
    "__mf",
    "print",
    "gc",
    "load",
    "setTimeout",
    "clearTimeout",
    "arguments",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceLang {
    Js,
    Ts,
}

impl SourceLang {
    pub fn from_path(path: &str) -> Self {
        if [".ts", ".mts", ".cts", ".tsx"]
            .iter()
            .any(|e| path.ends_with(e))
        {
            SourceLang::Ts
        } else {
            SourceLang::Js
        }
    }

    fn syntax(self) -> Syntax {
        match self {
            SourceLang::Ts => Syntax::Typescript(TsSyntax {
                tsx: false,
                decorators: false,
                ..Default::default()
            }),
            SourceLang::Js => Syntax::Es(EsSyntax {
                allow_return_outside_function: false,
                ..Default::default()
            }),
        }
    }
}

struct Session {
    cm: Lrc<SourceMap>,
    filename: String,
}

impl Session {
    fn new(filename: &str) -> Self {
        Self {
            cm: Lrc::new(SourceMap::default()),
            filename: filename.to_string(),
        }
    }

    fn parse(&self, src: &str, lang: SourceLang, module: bool) -> Result<Program, JsError> {
        let fm = self.cm.new_source_file(
            Lrc::new(FileName::Custom(self.filename.clone())),
            src.to_string(),
        );
        let lexer = Lexer::new(
            lang.syntax(),
            EsVersion::latest(),
            StringInput::from(&*fm),
            None,
        );
        let mut parser = Parser::new_from(lexer);
        let res = if module {
            parser.parse_module().map(Program::Module)
        } else {
            parser.parse_script().map(Program::Script)
        };
        let errors = parser.take_errors();
        let program = res.map_err(|e| self.error(e.span(), e.kind().msg().to_string()))?;
        if let Some(e) = errors.into_iter().next() {
            return Err(self.error(e.span(), e.kind().msg().to_string()));
        }
        Ok(program)
    }

    fn error(&self, span: swc_core::common::Span, msg: String) -> JsError {
        let loc = self.cm.lookup_char_pos(span.lo);
        JsError::Syntax {
            file: self.filename.clone(),
            line: loc.line,
            col: loc.col_display + 1,
            message: msg,
        }
    }

    fn emit(&self, program: &Program, target: EsVersion) -> String {
        let mut buf = Vec::new();
        {
            let mut emitter = Emitter {
                cfg: CodegenConfig::default()
                    .with_target(target)
                    .with_ascii_only(false),
                cm: self.cm.clone(),
                comments: None,
                wr: JsWriter::new(self.cm.clone(), "\n", &mut buf, None),
            };
            emitter
                .emit_program(program)
                .expect("in-memory codegen cannot fail");
        }
        String::from_utf8(buf).expect("swc emits UTF-8")
    }
}

fn with_globals<T>(f: impl FnOnce() -> T) -> T {
    GLOBALS.set(&Globals::new(), f)
}

/// Strip TypeScript syntax from an ES module, keeping ES2022 semantics (for the host `rquickjs`).
pub fn strip_typescript(src: &str, filename: &str, lang: SourceLang) -> Result<String, JsError> {
    with_globals(|| {
        let s = Session::new(filename);
        let mut program = s.parse(src, lang, true)?;
        if lang == SourceLang::Ts {
            let unresolved = Mark::new();
            let top_level = Mark::new();
            program.mutate(resolver(unresolved, top_level, true));
            program.mutate(typescript::typescript(
                typescript::Config::default(),
                unresolved,
                top_level,
            ));
            program.mutate(fixer(None));
        }
        Ok(s.emit(&program, EsVersion::Es2022))
    })
}

/// A device-side module converted for the runtime registry.
#[derive(Debug, Clone)]
pub struct DeviceModuleCode {
    /// CommonJS body (uses `module`, `exports`, `require`).
    pub cjs: String,
    /// `import`/`export … from` specifiers, in source order.
    pub imports: Vec<String>,
    /// Unresolved global references (checked against [`DEVICE_GLOBALS`]).
    pub free_vars: BTreeSet<String>,
}

/// TS/ESM device module → CommonJS body + import list + free-variable set.
pub fn device_module_to_cjs(
    src: &str,
    filename: &str,
    lang: SourceLang,
) -> Result<DeviceModuleCode, JsError> {
    with_globals(|| {
        let s = Session::new(filename);
        let mut program = s.parse(src, lang, true)?;
        let unresolved = Mark::new();
        let top_level = Mark::new();
        program.mutate(resolver(unresolved, top_level, lang == SourceLang::Ts));
        if lang == SourceLang::Ts {
            program.mutate(typescript::typescript(
                typescript::Config::default(),
                unresolved,
                top_level,
            ));
        }

        let mut imports = Vec::new();
        if let Program::Module(m) = &program {
            for item in &m.body {
                let src = match item {
                    ModuleItem::ModuleDecl(ModuleDecl::Import(i)) => Some(&i.src),
                    ModuleItem::ModuleDecl(ModuleDecl::ExportAll(e)) => Some(&e.src),
                    ModuleItem::ModuleDecl(ModuleDecl::ExportNamed(e)) => e.src.as_ref(),
                    _ => None,
                };
                if let Some(src) = src {
                    let spec = src.value.to_string_lossy().into_owned();
                    if !imports.contains(&spec) {
                        imports.push(spec);
                    }
                }
            }
        }
        let free_vars = collect_free_vars(&program, unresolved);

        let program = match program {
            Program::Module(m) => Program::Script(lower_esm(m)?),
            p => p,
        };
        let helpers = Helpers::new(false);
        let program = HELPERS.set(&helpers, || {
            let mut program = program;
            program.mutate(inject_helpers(unresolved));
            program.mutate(hygiene());
            program.mutate(fixer(None));
            program
        });
        Ok(DeviceModuleCode {
            cjs: s.emit(&program, EsVersion::Es2022),
            imports,
            free_vars,
        })
    })
}

fn ident(name: &str) -> Ident {
    Ident::new_no_ctxt(name.into(), DUMMY_SP)
}

fn str_lit(s: &str) -> Expr {
    Expr::Lit(Lit::Str(Str {
        span: DUMMY_SP,
        value: s.into(),
        raw: None,
    }))
}

/// `exports[name]` as an assignment target.
fn exports_member(name: &str) -> AssignTarget {
    AssignTarget::Simple(SimpleAssignTarget::Member(
        ident("exports").computed_member(str_lit(name)),
    ))
}

fn assign_export(name: &str, value: Expr) -> Stmt {
    value
        .make_assign_to(AssignOp::Assign, exports_member(name))
        .into_stmt()
}

fn require_call(src: &Str) -> Expr {
    ident("require").as_call(DUMMY_SP, vec![Expr::Lit(Lit::Str(src.clone())).as_arg()])
}

fn var_stmt(name: Ident, init: Expr) -> Stmt {
    Stmt::Decl(Decl::Var(Box::new(
        init.into_var_decl(VarDeclKind::Var, name.into()),
    )))
}

fn export_name(n: &ModuleExportName) -> String {
    match n {
        ModuleExportName::Ident(i) => i.sym.to_string(),
        ModuleExportName::Str(s) => s.value.to_string_lossy().into_owned(),
    }
}

/// Lower an ES module to a registry-CommonJS script body (`module`, `exports`, `require` in scope).
///
/// Unlike swc's `common_js` pass this emits plain `exports[name] = value` assignments (no
/// accessor descriptors / `Object.getOwnPropertyDescriptor`, which MicroQuickJS lacks). Exported
/// bindings are snapshotted after the module body runs, which is exact for non-cyclic modules.
fn lower_esm(m: Module) -> Result<Script, JsError> {
    let mut body = vec![Expr::Lit(Lit::Bool(Bool {
        span: DUMMY_SP,
        value: true,
    }))
    .make_assign_to(AssignOp::Assign, exports_member("__esModule"))
    .into_stmt()];
    let mut tail = Vec::new();
    let mut tmp_n = 0usize;
    let mut tmp = || {
        tmp_n += 1;
        private_ident(&format!("_m{tmp_n}"))
    };
    for item in m.body {
        let decl = match item {
            ModuleItem::Stmt(s) => {
                body.push(s);
                continue;
            }
            ModuleItem::ModuleDecl(d) => d,
        };
        match decl {
            ModuleDecl::Import(i) => {
                if i.type_only {
                    continue;
                }
                if i.specifiers.is_empty() {
                    body.push(require_call(&i.src).into_stmt());
                    continue;
                }
                let t = tmp();
                body.push(var_stmt(t.clone(), require_call(&i.src)));
                for spec in i.specifiers {
                    match spec {
                        ImportSpecifier::Named(n) if !n.is_type_only => {
                            let imported = n
                                .imported
                                .as_ref()
                                .map(export_name)
                                .unwrap_or_else(|| n.local.sym.to_string());
                            body.push(var_stmt(
                                n.local,
                                Expr::Member(t.clone().computed_member(str_lit(&imported))),
                            ));
                        }
                        ImportSpecifier::Named(_) => {}
                        ImportSpecifier::Default(d) => {
                            let call = ident("__mf_interop_default")
                                .as_call(DUMMY_SP, vec![t.clone().as_arg()]);
                            body.push(var_stmt(d.local, call));
                        }
                        ImportSpecifier::Namespace(ns) => {
                            body.push(var_stmt(ns.local, Expr::Ident(t.clone())))
                        }
                    }
                }
            }
            ModuleDecl::ExportDecl(e) => {
                let names: Vec<Ident> = match &e.decl {
                    Decl::Fn(f) => vec![f.ident.clone()],
                    Decl::Class(c) => vec![c.ident.clone()],
                    Decl::Var(v) => find_pat_ids(&v.decls),
                    _ => vec![],
                };
                body.push(Stmt::Decl(e.decl));
                for n in names {
                    tail.push(assign_export(&n.sym.clone(), Expr::Ident(n)));
                }
            }
            ModuleDecl::ExportNamed(n) if n.type_only => {}
            ModuleDecl::ExportNamed(n) => {
                let from = n.src.as_ref().map(|src| {
                    let t = tmp();
                    body.push(var_stmt(t.clone(), require_call(src)));
                    t
                });
                for spec in n.specifiers {
                    match (spec, &from) {
                        (ExportSpecifier::Named(s), _) if s.is_type_only => {}
                        (ExportSpecifier::Named(s), None) => {
                            let exported = s
                                .exported
                                .as_ref()
                                .map(export_name)
                                .unwrap_or_else(|| export_name(&s.orig));
                            if let ModuleExportName::Ident(orig) = s.orig {
                                tail.push(assign_export(&exported, Expr::Ident(orig)));
                            }
                        }
                        (ExportSpecifier::Named(s), Some(t)) => {
                            let orig = export_name(&s.orig);
                            let exported = s
                                .exported
                                .as_ref()
                                .map(export_name)
                                .unwrap_or_else(|| orig.clone());
                            tail.push(assign_export(
                                &exported,
                                Expr::Member(t.clone().computed_member(str_lit(&orig))),
                            ));
                        }
                        (ExportSpecifier::Namespace(ns), Some(t)) => tail.push(assign_export(
                            &export_name(&ns.name),
                            Expr::Ident(t.clone()),
                        )),
                        (ExportSpecifier::Default(d), Some(t)) => {
                            let call = ident("__mf_interop_default")
                                .as_call(DUMMY_SP, vec![t.clone().as_arg()]);
                            tail.push(assign_export(&d.exported.sym, call));
                        }
                        _ => {}
                    }
                }
            }
            ModuleDecl::ExportDefaultDecl(d) => match d.decl {
                DefaultDecl::Fn(f) => match f.ident.clone() {
                    Some(id) => {
                        body.push(Stmt::Decl(Decl::Fn(FnDecl {
                            ident: id.clone(),
                            declare: false,
                            function: f.function,
                        })));
                        tail.push(assign_export("default", Expr::Ident(id)));
                    }
                    None => body.push(assign_export("default", Expr::Fn(f))),
                },
                DefaultDecl::Class(c) => match c.ident.clone() {
                    Some(id) => {
                        body.push(Stmt::Decl(Decl::Class(ClassDecl {
                            ident: id.clone(),
                            declare: false,
                            class: c.class,
                        })));
                        tail.push(assign_export("default", Expr::Ident(id)));
                    }
                    None => body.push(assign_export("default", Expr::Class(c))),
                },
                DefaultDecl::TsInterfaceDecl(_) => {}
            },
            ModuleDecl::ExportDefaultExpr(e) => body.push(assign_export("default", *e.expr)),
            ModuleDecl::ExportAll(a) if a.type_only => {}
            ModuleDecl::ExportAll(a) => {
                let call = ident("__mf_export_star").as_call(
                    DUMMY_SP,
                    vec![ident("exports").as_arg(), require_call(&a.src).as_arg()],
                );
                body.push(call.into_stmt());
            }
            other => {
                return Err(JsError::Other(format!(
                    "unsupported module syntax in device module: {}",
                    match other {
                        ModuleDecl::TsImportEquals(_) => "`import x = require()`",
                        ModuleDecl::TsExportAssignment(_) => "`export =`",
                        ModuleDecl::TsNamespaceExport(_) => "`export as namespace`",
                        _ => "unknown",
                    }
                )))
            }
        }
    }
    body.extend(tail);
    Ok(Script {
        span: m.span,
        body,
        shebang: None,
    })
}

fn private_ident(name: &str) -> Ident {
    let mark = Mark::fresh(Mark::root());
    Ident::new(
        name.into(),
        DUMMY_SP,
        SyntaxContext::empty().apply_mark(mark),
    )
}

/// Result of analysing one lambda's `fn.toString()`.
#[derive(Debug, Clone)]
pub struct LambdaAnalysis {
    /// Source normalized to a function *expression* (method shorthand gets a `function` prefix).
    pub expr_source: String,
    pub free_vars: BTreeSet<String>,
}

/// Parse a captured lambda as an expression and compute its free variables.
pub fn analyze_lambda(source: &str, label: &str) -> Result<LambdaAnalysis, JsError> {
    let candidates = [
        source.trim().to_string(),
        format!("function {}", source.trim()),
    ];
    let mut first_err = None;
    for cand in candidates {
        let wrapped = format!("({cand});");
        let res = with_globals(|| -> Result<LambdaAnalysis, JsError> {
            let s = Session::new(label);
            let mut program = s.parse(&wrapped, SourceLang::Js, false)?;
            let func = match &program {
                Program::Script(Script { body, .. }) if body.len() == 1 => match &body[0] {
                    Stmt::Expr(ExprStmt { expr, .. }) => match &**expr {
                        Expr::Paren(p) => Some(p.expr.clone()),
                        _ => None,
                    },
                    _ => None,
                },
                _ => None,
            };
            let (is_async, is_gen) = match func.as_deref() {
                Some(Expr::Fn(f)) => (f.function.is_async, f.function.is_generator),
                Some(Expr::Arrow(a)) => (a.is_async, a.is_generator),
                _ => {
                    return Err(JsError::Lambda {
                        label: label.into(),
                        message: "lambda source is not a function expression".into(),
                    })
                }
            };
            if is_async || is_gen {
                return Err(JsError::Lambda {
                    label: label.into(),
                    message: "async / generator lambdas are not supported on the device (use ctx timers instead)".into(),
                });
            }
            let unresolved = Mark::new();
            let top_level = Mark::new();
            program.mutate(resolver(unresolved, top_level, false));
            Ok(LambdaAnalysis {
                expr_source: cand.clone(),
                free_vars: collect_free_vars(&program, unresolved),
            })
        });
        match res {
            Ok(a) => return Ok(a),
            Err(e @ JsError::Lambda { .. }) => return Err(e),
            Err(e) => {
                first_err.get_or_insert(e);
            }
        }
    }
    Err(first_err.unwrap())
}

/// Downlevel a TypeScript / ES2022 script to strict ES5 (`swc` TS strip + es2022 … es2015 +
/// inlined helpers).
pub fn downlevel_to_es5(src: &str, filename: &str, lang: SourceLang) -> Result<String, JsError> {
    with_globals(|| {
        let s = Session::new(filename);
        let program = s.parse(src, lang, false)?;
        let unresolved = Mark::new();
        let top_level = Mark::new();
        let helpers = Helpers::new(false);
        let program = HELPERS.set(&helpers, || {
            let mut p = program;
            p.mutate(resolver(unresolved, top_level, lang == SourceLang::Ts));
            if lang == SourceLang::Ts {
                p.mutate(typescript::typescript(
                    typescript::Config::default(),
                    unresolved,
                    top_level,
                ));
            }
            let mut es2022 = compat::es2022::Config::default();
            // No WeakMap in MicroQuickJS: lower `#private` to non-enumerable properties.
            es2022.class_properties.private_as_properties = true;
            es2022.class_properties.set_public_fields = true;
            p.mutate(compat::es2022::es2022(es2022, unresolved));
            p.mutate(compat::es2021::es2021());
            p.mutate(compat::es2020::es2020(Default::default(), unresolved));
            p.mutate(compat::es2019::es2019());
            p.mutate(compat::es2018::es2018(Default::default()));
            p.mutate(compat::es2017::es2017(Default::default(), unresolved));
            p.mutate(compat::es2016::es2016());
            let mut cfg = compat::es2015::Config::default();
            // MicroQuickJS has no Symbol / iterator protocol: assume arrays and use loose forms.
            cfg.for_of.assume_array = true;
            cfg.spread.loose = true;
            cfg.destructuring.loose = true;
            cfg.template_literal.ignore_to_primitive = true;
            p.mutate(compat::es2015::es2015(
                unresolved,
                None::<SingleThreadedComments>,
                cfg,
            ));
            p.mutate(inject_helpers(unresolved));
            override_helpers(&mut p);
            p.mutate(hygiene());
            p.mutate(fixer(None));
            p
        });
        let out = s.emit(&program, EsVersion::Es5);
        for marker in ["regeneratorRuntime", "_ts_generator", "_async_to_generator"] {
            if out.contains(marker) {
                return Err(JsError::Lambda {
                    label: filename.into(),
                    message: "async functions / generators are not supported on the device".into(),
                });
            }
        }
        verify_es5(&out, filename)?;
        Ok(out)
    })
}

/// MicroQuickJS-safe replacements for swc helpers that rely on APIs the device stdlib lacks
/// (`Object.getOwnPropertyNames`, `propertyIsEnumerable`, `getOwnPropertyDescriptors`,
/// `Object.create` property maps, `Object.freeze`, `Array.from`, …). Swapped in by name after helper injection.
const HELPER_OVERRIDES: &str = r#"
function _object_without_properties(source, excluded) {
    if (source == null) return {};
    var target = {}, keys = Object.keys(source), i;
    for (i = 0; i < keys.length; i++) if (excluded.indexOf(keys[i]) < 0) target[keys[i]] = source[keys[i]];
    return target;
}
function _object_without_properties_loose(source, excluded) {
    return _object_without_properties(source, excluded);
}
function _object_spread(target) {
    for (var i = 1; i < arguments.length; i++) {
        var source = arguments[i] != null ? arguments[i] : {}, keys = Object.keys(source), j;
        for (j = 0; j < keys.length; j++) target[keys[j]] = source[keys[j]];
    }
    return target;
}
function _object_spread_props(target, source) {
    source = source != null ? source : {};
    var keys = Object.keys(source), i;
    for (i = 0; i < keys.length; i++) target[keys[i]] = source[keys[i]];
    return target;
}
function _extends() {
    var target = arguments[0];
    for (var i = 1; i < arguments.length; i++) {
        var source = arguments[i], keys = Object.keys(source), j;
        for (j = 0; j < keys.length; j++) target[keys[j]] = source[keys[j]];
    }
    return target;
}
function _iterable_to_array(iter) {
    if (iter != null && typeof iter.length === "number") return Array.prototype.slice.call(iter);
    throw new TypeError("only array-like values can be spread on the device");
}
function _unsupported_iterable_to_array(o, minLen) {
    if (!o) return;
    if (typeof o === "string" || typeof o.length === "number") return Array.prototype.slice.call(o);
}
function _inherits(subClass, superClass) {
    if (typeof superClass !== "function" && superClass !== null) {
        throw new TypeError("Super expression must either be null or a function");
    }
    subClass.prototype = Object.create(superClass && superClass.prototype);
    Object.defineProperty(subClass.prototype, "constructor", { value: subClass, writable: true, configurable: true });
    if (superClass) Object.setPrototypeOf(subClass, superClass);
}
function _tagged_template_literal(strings, raw) {
    if (!raw) raw = strings.slice(0);
    strings.raw = raw;
    return strings;
}
function _tagged_template_literal_loose(strings, raw) {
    if (!raw) raw = strings.slice(0);
    strings.raw = raw;
    return strings;
}
"#;

fn override_helpers(program: &mut Program) {
    let Program::Script(script) = program else {
        return;
    };
    let Ok(Program::Script(overrides)) =
        Session::new("<helpers>").parse(HELPER_OVERRIDES, SourceLang::Js, false)
    else {
        unreachable!("helper overrides must parse")
    };
    let replacements: Vec<FnDecl> = overrides
        .body
        .into_iter()
        .filter_map(|s| match s {
            Stmt::Decl(Decl::Fn(f)) => Some(f),
            _ => None,
        })
        .collect();
    let present: BTreeSet<String> = script
        .body
        .iter()
        .filter_map(|s| match s {
            Stmt::Decl(Decl::Fn(f)) => Some(f.ident.sym.to_string()),
            _ => None,
        })
        .collect();
    for stmt in script.body.iter_mut() {
        if let Stmt::Decl(Decl::Fn(f)) = stmt {
            if let Some(r) = replacements.iter().find(|r| r.ident.sym == f.ident.sym) {
                f.function = r.function.clone();
            }
        }
    }
    // `_object_without_properties_loose` delegates to `_object_without_properties`.
    if present.contains("_object_without_properties_loose")
        && !present.contains("_object_without_properties")
    {
        if let Some(r) = replacements
            .into_iter()
            .find(|r| r.ident.sym == "_object_without_properties")
        {
            script.body.insert(0, Stmt::Decl(Decl::Fn(r)));
        }
    }
}

/// Re-parse with ES5 constraints: reject any `let`/`const`, arrows, classes, template literals … left over.
fn verify_es5(src: &str, filename: &str) -> Result<(), JsError> {
    let s = Session::new(filename);
    let program = s.parse(src, SourceLang::Js, false)?;
    struct Es6Finder(Option<(swc_core::common::Span, &'static str)>);
    impl Visit for Es6Finder {
        fn visit_var_decl(&mut self, n: &VarDecl) {
            if n.kind != VarDeclKind::Var {
                self.0.get_or_insert((n.span, "let/const"));
            }
            n.visit_children_with(self);
        }
        fn visit_arrow_expr(&mut self, n: &ArrowExpr) {
            self.0.get_or_insert((n.span, "arrow function"));
        }
        fn visit_class(&mut self, n: &Class) {
            self.0.get_or_insert((n.span, "class"));
        }
        fn visit_tpl(&mut self, n: &Tpl) {
            self.0.get_or_insert((n.span, "template literal"));
        }
        fn visit_spread_element(&mut self, n: &SpreadElement) {
            self.0.get_or_insert((n.span(), "spread"));
        }
        fn visit_object_pat(&mut self, n: &ObjectPat) {
            self.0.get_or_insert((n.span, "destructuring"));
        }
        fn visit_array_pat(&mut self, n: &ArrayPat) {
            self.0.get_or_insert((n.span, "destructuring"));
        }
    }
    let mut f = Es6Finder(None);
    program.visit_with(&mut f);
    if let Some((span, what)) = f.0 {
        return Err(s.error(span, format!("internal: {what} survived ES5 downleveling")));
    }
    Ok(())
}

/// Identifiers referenced but never declared (resolver's `unresolved` context), excluding
/// `typeof x` probes.
fn collect_free_vars(program: &Program, unresolved: Mark) -> BTreeSet<String> {
    struct Finder {
        unresolved: SyntaxContext,
        out: BTreeSet<String>,
    }
    impl Visit for Finder {
        fn visit_ident(&mut self, i: &Ident) {
            if i.ctxt == self.unresolved {
                self.out.insert(i.sym.to_string());
            }
        }
        fn visit_unary_expr(&mut self, n: &UnaryExpr) {
            if n.op == UnaryOp::TypeOf && matches!(&*n.arg, Expr::Ident(_)) {
                return;
            }
            n.visit_children_with(self);
        }
    }
    let mut f = Finder {
        unresolved: SyntaxContext::empty().apply_mark(unresolved),
        out: BTreeSet::new(),
    };
    program.visit_with(&mut f);
    f.out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_types() {
        let out = strip_typescript(
            "import type { X } from './x';\ninterface A { a: number }\nexport const f = (a: number): string => `${a as number}`;\nenum E { A = 1 }\nexport default E;",
            "t.ts",
            SourceLang::Ts,
        )
        .unwrap();
        assert!(
            !out.contains("interface") && !out.contains(": number") && !out.contains("./x"),
            "{out}"
        );
        assert!(
            out.contains("=>") && out.contains("export default"),
            "{out}"
        );
    }

    #[test]
    fn downlevels_es2022_to_es5_that_mquickjs_compiles() {
        let src = r#"
            interface Shape { n: number }
            class Base implements Shape { n: number; constructor(n: number) { this.n = n; } get double() { return this.n * 2; } }
            class Counter extends Base { #hits = 0; static zero = 0; bump(by = 1) { this.#hits += by; return this.#hits; } }
            const { a, b: [c, ...rest], ...others } = { a: 1, b: [2, 3, 4], d: 5, e: 6 };
            let parts = [...rest, c, ...[a]];
            for (const p of parts) { globalThis.x = `p=${p}`; }
            const o = { a, ['k' + c]: 1, m() { return this.a ?? 0; } };
            const f = (x, { y = 2 } = {}) => x?.z ?? y ** 2;
            let q = null; q ||= 3; q &&= 4;
            label: for (let i = 0; i < 3; i++) { const g = () => i; if (g() > 1) break label; }
            const ctr = new Counter(21);
            ctr.bump(); ctr.bump(2);
            const spread = { ...others, z: 1 };
            const tagged = ((s, ...v) => s.raw.join("|") + v.join(","))`a${1}b${2}`;
            globalThis.result = JSON.stringify([ctr.double, ctr.bump(), parts, o.m(), o.k2, f({ z: 9 }), f(null), q,
                Object.keys(spread).join(), tagged, globalThis.x]);
        "#;
        let es5 = downlevel_to_es5(src, "es2022.ts", SourceLang::Ts).unwrap();
        // `downlevel_to_es5` re-parses its output and rejects any surviving ES2015+ syntax.
        assert!(!es5.contains("=>"), "{es5}");
        assert!(
            !es5.contains("WeakMap") && !es5.contains("iterator_helper"),
            "{es5}"
        );
        let bc = crate::mqjs::compile_es5_to_bytecode32(&es5, "es2022.js")
            .unwrap_or_else(|e| panic!("{e}\n{es5}"));
        assert_eq!(bc.magic(), 0xacfb);
        // …and it behaves identically when executed by (host) MicroQuickJS.
        let out = crate::mqjs::eval_on_host(&format!("{es5}\n;globalThis.result"))
            .unwrap_or_else(|e| panic!("{e}\n{es5}"));
        assert_eq!(out, r#"[42,4,[3,4,2,1],1,1,9,4,4,"d,e,z","a|b|1,2","p=1"]"#);
    }

    #[test]
    fn free_vars_of_lambda() {
        let a = analyze_lambda(
            "(ctx, env) => { env.light.toggle(); Math.max(1, limit); }",
            "l",
        )
        .unwrap();
        assert_eq!(
            a.free_vars.into_iter().collect::<Vec<_>>(),
            vec!["Math".to_string(), "limit".to_string()]
        );
        let a = analyze_lambda(
            "onClick(ctx, env) { return typeof foo === 'undefined' ? env : ctx; }",
            "m",
        )
        .unwrap();
        assert!(a.expr_source.starts_with("function onClick"));
        assert!(a.free_vars.is_empty());
        assert!(matches!(
            analyze_lambda("async () => 1", "a"),
            Err(JsError::Lambda { .. })
        ));
    }
}
