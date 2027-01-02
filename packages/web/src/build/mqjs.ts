/** Runs mquickjs.wasm (wasm-src/mqjs_wasm_compile.c): ES5 to the bytecode of the 32-bit MicroQuickJS in the firmware. */

import { instantiateFrom, type EmscriptenFactory } from "./emscripten.ts";

/** As in crates/mf-js: it is part of the bytecode. */
const RUNTIME_FILENAME = "runtime.es5.js";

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

export class MqjsCompiler {
    readonly #mod: MqjsModule;

    private constructor(mod: MqjsModule) {
        this.#mod = mod;
    }

    static async create(factory: EmscriptenFactory<MqjsModule>, wasm: WebAssembly.Module): Promise<MqjsCompiler> {
        return new MqjsCompiler(await factory({ instantiateWasm: instantiateFrom(wasm) }));
    }

    compile(source: string): { bytes: Uint8Array; version: number } {
        const m = this.#mod;
        const srcLen = m.lengthBytesUTF8(source);
        const nameLen = m.lengthBytesUTF8(RUNTIME_FILENAME);
        const errCap = 4096;
        const src = m._malloc(srcLen + 1);
        const name = m._malloc(nameLen + 1);
        const outs = m._malloc(12); // uint8_t *out_buf | uint32_t out_len | uint16_t out_bc_ver
        const err = m._malloc(errCap);
        try {
            m.stringToUTF8(source, src, srcLen + 1);
            m.stringToUTF8(RUNTIME_FILENAME, name, nameLen + 1);
            const rc = m._mf_mqjs_compile_32_named(src, srcLen, name, outs, outs + 4, outs + 8, err, errCap);
            if (rc !== 0) {
                throw new Error(`mquickjs compile error in ${RUNTIME_FILENAME}: ${m.UTF8ToString(err).trim() || "unknown error"}`);
            }
            // Only after the call: memory growth replaces these views
            const ptr = m.HEAPU32[outs >> 2];
            const len = m.HEAPU32[(outs + 4) >> 2];
            const version = m.HEAPU16[(outs + 8) >> 1];
            const bytes = m.HEAPU8.slice(ptr, ptr + len);
            m._free(ptr);
            return { bytes, version };
        } finally {
            m._free(src);
            m._free(name);
            m._free(outs);
            m._free(err);
        }
    }

    /**
     * `smoke_test_runtime` of crates/mf-js, on the bytecode: wasm32 has the layout of the ESP32, so it is loaded and run like
     * in the firmware. The runtime must define the two entry points.
     */
    smokeTest(bytecode: Uint8Array): void {
        const m = this.#mod;
        const probe = "typeof globalThis.__mf_init + ',' + typeof globalThis.__mf_dispatch";
        const outCap = 16384;
        const bc = m._malloc(bytecode.length);
        const src = m._malloc(probe.length + 1);
        const out = m._malloc(outCap);
        try {
            m.HEAPU8.set(bytecode, bc);
            m.stringToUTF8(probe, src, probe.length + 1);
            const rc = m._mf_mqjs_run_32(bc, bytecode.length, src, probe.length, out, outCap);
            const text = m.UTF8ToString(out);
            if (rc !== 0) {
                throw new Error(`bytecode failed to run on 32-bit MicroQuickJS: ${text.trim()}`);
            }
            if (text !== "function,function") {
                throw new Error(`runtime bytecode does not define __mf_init/__mf_dispatch (${text})`);
            }
        } finally {
            m._free(bc);
            m._free(src);
            m._free(out);
        }
    }
}
