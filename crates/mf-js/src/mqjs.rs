//! Embedded `bellard/mquickjs` 64->32-bit bytecode compiler (`JS_PrepareBytecode64to32`).

use std::ffi::{c_char, CString};
use std::sync::Mutex;

/// Host compile arena (the generated device runtime is far smaller than the 64 KiB slot).
const COMPILE_MEM_SIZE: usize = 16 << 20;

extern "C" {
    fn mf_mqjs_compile(
        src: *const c_char,
        src_len: usize,
        filename: *const c_char,
        mem_size: usize,
        out: *mut *mut u8,
        out_len: *mut usize,
        bc_version: *mut u16,
        err: *mut c_char,
        err_cap: usize,
    ) -> i32;
    fn mf_mqjs_eval(
        src: *const c_char,
        src_len: usize,
        mem_size: usize,
        out: *mut c_char,
        out_cap: usize,
    ) -> i32;
    fn mf_mqjs_free(p: *mut u8);
    fn mf_mqjs_header32_size() -> usize;
}

/// Serialize access: mquickjs keeps no global mutable state, but the cost is negligible
/// and it keeps the C side trivially safe under parallel `cargo test`.
static COMPILER: Mutex<()> = Mutex::new(());

/// Canonical `base_addr == 0` 32-bit MicroQuickJS bytecode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bytecode32 {
    /// `JSBytecodeHeader32` (16 bytes) followed by the relocatable heap image.
    pub bytes: Vec<u8>,
    /// `JS_BYTECODE_VERSION_32` reported by the compiler.
    pub version: u16,
}

impl Bytecode32 {
    pub fn magic(&self) -> u16 {
        u16::from_le_bytes([self.bytes[0], self.bytes[1]])
    }

    pub fn base_addr(&self) -> u32 {
        u32::from_le_bytes(self.bytes[4..8].try_into().unwrap())
    }

    pub fn header_len() -> usize {
        unsafe { mf_mqjs_header32_size() }
    }
}

#[derive(Debug, thiserror::Error)]
#[error("mquickjs compile error in {filename}: {message}")]
pub struct CompileError {
    pub filename: String,
    pub message: String,
}

/// Compile strict ES5 `source` to 32-bit mquickjs bytecode (`mqjs -m32 -o` equivalent,
/// with `JS_EVAL_STRIP_COL`).
pub fn compile_es5_to_bytecode32(source: &str, filename: &str) -> Result<Bytecode32, CompileError> {
    let _guard = COMPILER.lock().unwrap_or_else(|e| e.into_inner());
    let c_src = CString::new(source).map_err(|_| CompileError {
        filename: filename.into(),
        message: "source contains a NUL byte".into(),
    })?;
    let c_name = CString::new(filename.replace('\0', "")).unwrap();
    let mut out: *mut u8 = std::ptr::null_mut();
    let mut out_len = 0usize;
    let mut version = 0u16;
    let mut err = vec![0u8; 4096];
    let rc = unsafe {
        mf_mqjs_compile(
            c_src.as_ptr(),
            source.len(),
            c_name.as_ptr(),
            COMPILE_MEM_SIZE,
            &mut out,
            &mut out_len,
            &mut version,
            err.as_mut_ptr() as *mut c_char,
            err.len(),
        )
    };
    if rc != 0 || out.is_null() {
        let end = err.iter().position(|&b| b == 0).unwrap_or(err.len());
        let mut message = String::from_utf8_lossy(&err[..end]).trim().to_string();
        if message.is_empty() {
            message = "unknown error".into();
        }
        return Err(CompileError {
            filename: filename.into(),
            message,
        });
    }
    let bytes = unsafe { std::slice::from_raw_parts(out, out_len) }.to_vec();
    unsafe { mf_mqjs_free(out) };
    Ok(Bytecode32 { bytes, version })
}

/// Evaluate an ES5 script in a full host-side 64-bit MicroQuickJS context built from the same
/// canonical stdlib (stubbed `__mf` bindings) and return the string value of its last expression.
/// Lets the build smoke-test generated runtimes under the real device interpreter semantics.
pub fn eval_on_host(source: &str) -> Result<String, CompileError> {
    let _guard = COMPILER.lock().unwrap_or_else(|e| e.into_inner());
    let c_src = CString::new(source).map_err(|_| CompileError {
        filename: "<host-check>".into(),
        message: "source contains a NUL byte".into(),
    })?;
    let mut out = vec![0u8; 64 * 1024];
    let rc = unsafe {
        mf_mqjs_eval(
            c_src.as_ptr(),
            source.len(),
            COMPILE_MEM_SIZE,
            out.as_mut_ptr() as *mut c_char,
            out.len(),
        )
    };
    let end = out.iter().position(|&b| b == 0).unwrap_or(out.len());
    let text = String::from_utf8_lossy(&out[..end]).into_owned();
    if rc != 0 {
        return Err(CompileError {
            filename: "<host-check>".into(),
            message: text.trim().to_string(),
        });
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compiles_es5_to_32bit_bytecode() {
        let bc =
            compile_es5_to_bytecode32("var x = 1 + 2; function f(a) { return a * x; }", "t.js")
                .unwrap();
        assert_eq!(bc.magic(), mf_bundle::JS_BYTECODE_MAGIC);
        assert_eq!(bc.version, mf_bundle::JS_BYTECODE_VERSION_32);
        assert_eq!(bc.base_addr(), 0);
        assert_eq!(Bytecode32::header_len(), 16);
        assert!(bc.bytes.len() > 16);
        // Deterministic output.
        let again =
            compile_es5_to_bytecode32("var x = 1 + 2; function f(a) { return a * x; }", "t.js")
                .unwrap();
        assert_eq!(bc, again);
    }

    #[test]
    fn evaluates_on_host_mquickjs() {
        assert_eq!(
            eval_on_host(
                "var a = [1, 2, 3]; JSON.stringify(a.map(function (x) { return x * 2; }))"
            )
            .unwrap(),
            "[2,4,6]"
        );
        assert_eq!(eval_on_host("typeof __mf.matterSet").unwrap(), "function");
        let err = eval_on_host("undeclared_thing + 1").unwrap_err();
        assert!(err.message.contains("undeclared_thing"), "{err}");
    }

    #[test]
    fn reports_syntax_errors() {
        let err = compile_es5_to_bytecode32("var = ;", "bad.js").unwrap_err();
        assert!(
            err.message.to_lowercase().contains("syntax") || err.message.contains("expect"),
            "{err}"
        );
    }
}
