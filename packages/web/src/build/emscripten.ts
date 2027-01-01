/**
 * Minimal typings for the Emscripten ES6 factories emitted by scripts/build-wasm-tools.sh
 * (`createLd` in public/wasm/ld.mjs, `createMqjs` in public/wasm/mquickjs.mjs).
 */

export interface EmscriptenFS {
    mkdirTree(path: string): void;
    writeFile(path: string, data: Uint8Array | string, opts?: { canOwn?: boolean }): void;
    readFile(path: string): Uint8Array;
    analyzePath(path: string): { exists: boolean };
    chdir(path: string): void;
}

export interface EmscriptenModuleOptions {
    print?: (line: string) => void;
    printErr?: (line: string) => void;
    /** Called with the instantiation imports; returns `{}` and calls `done` asynchronously. */
    instantiateWasm?: (
        imports: WebAssembly.Imports,
        done: (instance: WebAssembly.Instance, module: WebAssembly.Module) => void,
    ) => object;
    /** Replaces Node's `process.exitCode = status`: `exit()` inside the tool must only end callMain. */
    quit?: (status: number, toThrow: unknown) => never;
}

export type EmscriptenFactory<M> = (options?: EmscriptenModuleOptions) => Promise<M>;

/** Instantiates a run from one compiled WebAssembly.Module (compile once, cheap fresh instances). */
export function instantiateFrom(module: WebAssembly.Module): NonNullable<EmscriptenModuleOptions["instantiateWasm"]> {
    return (imports, done) => {
        void WebAssembly.instantiate(module, imports).then(instance => done(instance, module));
        return {};
    };
}

/** Compiles a fetched (streaming when served as application/wasm) or in-memory wasm binary. */
export async function compileWasm(source: Response | BufferSource): Promise<WebAssembly.Module> {
    if (source instanceof Response) {
        if (!source.ok) {
            throw new Error(`fetching ${source.url}: HTTP ${source.status}`);
        }
        if (source.headers.get("content-type")?.startsWith("application/wasm")) {
            return WebAssembly.compileStreaming(source);
        }
        return WebAssembly.compile(await source.arrayBuffer());
    }
    return WebAssembly.compile(source);
}
