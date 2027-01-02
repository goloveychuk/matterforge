//! Compiles the embedded `bellard/mquickjs` host compiler (`mqjs -m32` equivalent) against the
//! canonical 64-bit MatterForge stdlib tables in `shared/mquickjs/generated/`.
//!
//! mquickjs exports the same C API names as QuickJS-NG (`JS_Eval`, `JS_NewContext`, …), which
//! `rquickjs` links into the same binary. A first pass compiles the sources to object files and
//! reads their global symbols (with the pure-Rust `object` crate); the second pass force-includes a
//! generated header that renames every one of them to `mfq_<name>`, so both engines coexist.
//!
//! Also embeds `packages/sdk`. Without the `host` feature (codegen only, e.g. `wasm32-unknown-unknown`) that is only the code
//! for devices, and no C is compiled.

#[cfg(feature = "host")]
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

#[cfg(feature = "host")]
const SOURCES: [&str; 4] = ["mquickjs.c", "dtoa.c", "libm.c", "cutils.c"];

#[cfg(feature = "host")]
fn base_build(inc: &Path, upstream: &Path, generated: &Path, manifest_dir: &Path) -> cc::Build {
    let mut build = cc::Build::new();
    build
        .include(inc)
        .include(upstream)
        .include(generated)
        .define("_GNU_SOURCE", None)
        .flag_if_supported("-fno-math-errno")
        .flag_if_supported("-fno-trapping-math")
        .opt_level(2)
        .warnings(false)
        .extra_warnings(false)
        .flag_if_supported("-w");
    for f in SOURCES {
        build.file(upstream.join(f));
    }
    build.file(manifest_dir.join("src/mqjs_host_compile.c"));
    build
}

#[cfg(feature = "host")]
fn exported_symbols(objects: &[PathBuf], strip_underscore: bool) -> BTreeSet<String> {
    use object::{Object, ObjectSymbol};
    let mut out = BTreeSet::new();
    for o in objects {
        let data = std::fs::read(o).unwrap();
        let file = object::File::parse(&*data).unwrap_or_else(|e| panic!("{}: {e}", o.display()));
        for sym in file.symbols() {
            if !(sym.is_global() && sym.is_definition()) {
                continue;
            }
            let Ok(name) = sym.name() else { continue };
            let name = if strip_underscore {
                name.strip_prefix('_').unwrap_or(name)
            } else {
                name
            };
            if name.starts_with("mf_mqjs_") || name.is_empty() || name.contains('.') {
                continue;
            }
            out.insert(name.to_string());
        }
    }
    out
}

/// Writes `sdk_files.rs`: path and text of each file, see `src/modules.rs`.
fn embed_sdk(sdk: &Path) {
    let mut files = Vec::new();
    for dir in ["src", "src/drivers", "examples"] {
        println!("cargo:rerun-if-changed={}", sdk.join(dir).display());
        for entry in std::fs::read_dir(sdk.join(dir)).unwrap() {
            let name = entry.unwrap().file_name().into_string().unwrap();
            if name.ends_with(".device.ts") || cfg!(feature = "host") && name.ends_with(".ts") {
                files.push(format!("{dir}/{name}"));
            }
        }
    }
    if cfg!(feature = "host") {
        let model = "dist/matter-model.bundle.js";
        println!("cargo:rerun-if-changed={}", sdk.join(model).display());
        assert!(
            sdk.join(model).is_file(),
            "packages/sdk/{model} is missing: run `npm ci && npm run build`"
        );
        files.push(model.into());
    }
    files.sort();
    let mut list = String::from("&[\n");
    for file in files {
        let path = sdk.join(&file);
        list.push_str(&format!("({file:?}, include_str!({path:?})),\n"));
    }
    list.push(']');
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    std::fs::write(out.join("sdk_files.rs"), list).unwrap();
}

fn main() {
    let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let root = std::env::var_os("MATTERFORGE_ROOT")
        .map(PathBuf::from)
        .unwrap_or_else(|| manifest_dir.join("../.."));
    println!("cargo:rerun-if-env-changed=MATTERFORGE_ROOT");
    println!("cargo:rerun-if-changed=build.rs");
    embed_sdk(&root.join("packages/sdk"));
    #[cfg(feature = "host")]
    build_mquickjs(&manifest_dir, &root);
}

#[cfg(feature = "host")]
fn build_mquickjs(manifest_dir: &Path, root: &Path) {
    let upstream = root.join("third_party/mquickjs");
    let generated = root.join("shared/mquickjs/generated");

    for f in SOURCES.iter().chain(&["mquickjs.h", "mquickjs_priv.h"]) {
        assert!(
            upstream.join(f).exists(),
            "mquickjs upstream source {} not found (set MATTERFORGE_ROOT to the matterforge checkout)",
            upstream.join(f).display()
        );
    }

    // mquickjs.c does `#include "mquickjs_atom.h"`: provide the canonical 64-bit host atom table
    // under that name. Only OUT_DIR is written, never the shared/ contract files.
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let inc = out.join("mqjs_include");
    std::fs::create_dir_all(&inc).unwrap();
    std::fs::copy(
        generated.join("mquickjs_atom_64.h"),
        inc.join("mquickjs_atom.h"),
    )
    .unwrap();

    // Pass 1: discover exported symbols.
    let objects = base_build(&inc, &upstream, &generated, manifest_dir).compile_intermediates();
    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let symbols = exported_symbols(&objects, matches!(target_os.as_str(), "macos" | "ios"));
    assert!(
        symbols.contains("JS_NewContext2"),
        "symbol scan failed: {symbols:?}"
    );
    let mut header = String::from("/* generated by mf-js/build.rs: namespace mquickjs away from QuickJS-NG */\n#pragma once\n");
    for s in &symbols {
        header.push_str(&format!("#define {s} mfq_{s}\n"));
    }
    let ns_header = inc.join("mqjs_namespace.h");
    std::fs::write(&ns_header, header).unwrap();

    // Pass 2: the real build with every symbol renamed.
    let mut build = base_build(&inc, &upstream, &generated, manifest_dir);
    build.flag("-include").flag(ns_header.to_str().unwrap());
    build.compile("mqjs_host");

    println!("cargo:rerun-if-changed=src/mqjs_host_compile.c");
    for f in SOURCES.iter().chain(&[
        "mquickjs.h",
        "mquickjs_priv.h",
        "mquickjs_opcode.h",
        "cutils.h",
        "dtoa.h",
        "libm.h",
    ]) {
        println!("cargo:rerun-if-changed={}", upstream.join(f).display());
    }
    for f in [
        "mf_stdlib_64.h",
        "mquickjs_atom_64.h",
        "mf_stdlib_fingerprint.txt",
    ] {
        println!("cargo:rerun-if-changed={}", generated.join(f).display());
    }
}
