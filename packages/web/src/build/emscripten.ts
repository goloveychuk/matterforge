/** What ld.mjs and mquickjs.mjs export (scripts/build-wasm-tools.sh). */

export interface EmscriptenFS {
    mkdirTree(path: string): void;
    writeFile(path: string, data: Uint8Array | string, opts?: { canOwn?: boolean }): void;
    readFile(path: string): Uint8Array;
    chdir(path: string): void;
}

interface EmscriptenModuleOptions {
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

export async function compileWasm(source: Response): Promise<WebAssembly.Module> {
    if (!source.ok) {
        throw new Error(`fetching ${source.url}: HTTP ${source.status}`);
    }
    // Not every static host serves it with the type that streaming needs
    if (source.headers.get("content-type")?.startsWith("application/wasm")) {
        return WebAssembly.compileStreaming(source);
    }
    return WebAssembly.compile(await source.arrayBuffer());
}
