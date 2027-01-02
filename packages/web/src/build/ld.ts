/**
 * Runs ld.wasm, GNU ld for riscv32-esp-elf, on an SDK in memory. `--gc-sections` keeps only the Matter clusters that
 * device_manifest.o references.
 *
 * GNU ld keeps global state and ends with exit(), so every link gets a fresh instance of the once-compiled module.
 */

import { instantiateFrom, type EmscriptenFactory, type EmscriptenFS } from "./emscripten.ts";

export interface LdModule {
    FS: EmscriptenFS;
    callMain(args: string[]): number;
}

interface LinkResult {
    exitCode: number;
    elf: Uint8Array | undefined;
    /** Lines of stdout and stderr. */
    log: string[];
    /** Without the time to start ld. */
    linkMs: number;
}

const SDK_ROOT = "/sdk";
const ELF = "/out/firmware.elf";

const dirname = (path: string) => path.slice(0, path.lastIndexOf("/"));

export class WasmLinker {
    readonly #factory: EmscriptenFactory<LdModule>;
    readonly #wasm: WebAssembly.Module;

    constructor(factory: EmscriptenFactory<LdModule>, wasm: WebAssembly.Module) {
        this.#factory = factory;
        this.#wasm = wasm;
    }

    /** `files`: the SDK, by paths from its root. */
    async link(files: ReadonlyMap<string, Uint8Array>, args: readonly string[] = []): Promise<LinkResult> {
        const log: string[] = [];
        const ld = await this.#factory({
            instantiateWasm: instantiateFrom(this.#wasm),
            print: line => log.push(line),
            printErr: line => log.push(line),
            quit: (_status, toThrow) => {
                throw toThrow;
            },
        });
        for (const dir of new Set([ELF, ...[...files.keys()].map(path => `${SDK_ROOT}/${path}`)].map(dirname))) {
            ld.FS.mkdirTree(dir);
        }
        for (const [path, data] of files) {
            // canOwn: MEMFS references the caller's bytes instead of copying ~90 MB of archives (ld only reads them)
            ld.FS.writeFile(`${SDK_ROOT}/${path}`, data, { canOwn: true });
        }
        ld.FS.chdir(SDK_ROOT);

        const start = performance.now();
        let exitCode: number;
        try {
            exitCode = ld.callMain(["@link.rsp", "-o", ELF, ...args]);
        } catch (err) {
            log.push(`ld aborted: ${err instanceof Error ? err.message : String(err)}`);
            exitCode = 134;
        }
        const linkMs = performance.now() - start;
        return { exitCode, elf: exitCode === 0 ? ld.FS.readFile(ELF) : undefined, log, linkMs };
    }
}
