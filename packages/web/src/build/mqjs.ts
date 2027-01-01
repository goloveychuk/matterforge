/**
 * Typed bridge to mquickjs.wasm (`mf_mqjs_compile_32`): strict ES5 → canonical `base_addr == 0` 32-bit
 * MicroQuickJS bytecode, with the same content as from `matterforge check` (crates/mf-js `JS_PrepareBytecode64to32`).
 */

import { instantiateFrom, type EmscriptenFactory } from "./emscripten.ts";

export const JS_BYTECODE_MAGIC = 0xacfb;
export const JS_BYTECODE_VERSION_32 = 0x0001;
export const BYTECODE_HEADER_LEN = 16;
/** Filename crates/mf-js passes for the generated runtime (it is stored in the bytecode debug info). */
export const RUNTIME_FILENAME = "runtime.es5.js";

export interface MqjsModule {
    HEAPU8: Uint8Array;
    HEAPU16: Uint16Array;
    HEAPU32: Uint32Array;
    _malloc(size: number): number;
    _free(ptr: number): void;
    _mf_mqjs_compile_32_named(
        src: number,
        srcLen: number,
        filename: number,
        outBuf: number,
        outLen: number,
        outBcVer: number,
        errBuf: number,
        errCap: number,
    ): number;
    _mf_mqjs_run_32(bc: number, bcLen: number, probe: number, probeLen: number, out: number, outCap: number): number;
    stringToUTF8(str: string, ptr: number, max: number): void;
    lengthBytesUTF8(str: string): number;
    UTF8ToString(ptr: number, max?: number): string;
}

export interface Bytecode32 {
    /** 16-byte JSBytecodeHeader32 followed by the relocatable heap image. */
    bytes: Uint8Array;
    version: number;
    magic: number;
    baseAddr: number;
}

export class MqjsCompileError extends Error {
    override name = "MqjsCompileError";
}

export class MqjsCompiler {
    readonly #mod: MqjsModule;

    private constructor(mod: MqjsModule) {
        this.#mod = mod;
    }

    static async create(factory: EmscriptenFactory<MqjsModule>, wasm: WebAssembly.Module): Promise<MqjsCompiler> {
        return new MqjsCompiler(await factory({ instantiateWasm: instantiateFrom(wasm) }));
    }

    compile(source: string, filename = RUNTIME_FILENAME): Bytecode32 {
        const m = this.#mod;
        const srcLen = m.lengthBytesUTF8(source);
        const nameLen = m.lengthBytesUTF8(filename);
        const errCap = 4096;
        const src = m._malloc(srcLen + 1);
        const name = m._malloc(nameLen + 1);
        const outs = m._malloc(12); // uint8_t *out_buf | uint32_t out_len | uint16_t out_bc_ver
        const err = m._malloc(errCap);
        try {
            m.stringToUTF8(source, src, srcLen + 1);
            m.stringToUTF8(filename, name, nameLen + 1);
            const rc = m._mf_mqjs_compile_32_named(src, srcLen, name, outs, outs + 4, outs + 8, err, errCap);
            if (rc !== 0) {
                const message = m.UTF8ToString(err).trim() || "unknown error";
                throw new MqjsCompileError(`mquickjs compile error in ${filename}: ${message}`);
            }
            // Read the HEAP views only after the call: memory growth replaces them.
            const ptr = m.HEAPU32[outs >> 2];
            const len = m.HEAPU32[(outs + 4) >> 2];
            const version = m.HEAPU16[(outs + 8) >> 1];
            const bytes = m.HEAPU8.slice(ptr, ptr + len);
            m._free(ptr);
            const view = new DataView(bytes.buffer);
            return { bytes, version, magic: view.getUint16(0, true), baseAddr: view.getUint32(4, true) };
        } finally {
            m._free(src);
            m._free(name);
            m._free(outs);
            m._free(err);
        }
    }

    /**
     * Loads `bytecode` on a real 32-bit MicroQuickJS (wasm32 has the ESP32 layout) exactly like the firmware's
     * mf_vm.c (JS_RelocateBytecode, JS_LoadBytecode, JS_Run; stub `__mf` bindings), then returns the string value of
     * `probe`. Throws with the exception text.
     */
    run(bytecode: Uint8Array, probe: string): string {
        const m = this.#mod;
        const probeLen = m.lengthBytesUTF8(probe);
        const outCap = 16384;
        const bc = m._malloc(bytecode.length);
        const src = m._malloc(probeLen + 1);
        const out = m._malloc(outCap);
        try {
            m.HEAPU8.set(bytecode, bc);
            m.stringToUTF8(probe, src, probeLen + 1);
            const rc = m._mf_mqjs_run_32(bc, bytecode.length, src, probeLen, out, outCap);
            const text = m.UTF8ToString(out);
            if (rc !== 0) {
                throw new MqjsCompileError(`bytecode failed to run on 32-bit MicroQuickJS: ${text.trim()}`);
            }
            return text;
        } finally {
            m._free(bc);
            m._free(src);
            m._free(out);
        }
    }

    /** `smoke_test_runtime` of crates/mf-js, on the compiled bytecode: the runtime must define the two entrypoints. */
    smokeTest(bytecode: Uint8Array): void {
        const out = this.run(bytecode, "typeof globalThis.__mf_init + ',' + typeof globalThis.__mf_dispatch");
        if (out !== "function,function") {
            throw new MqjsCompileError(`runtime bytecode does not define __mf_init/__mf_dispatch (${out})`);
        }
    }
}
