/**
 * Typed bridge to ld.wasm (GNU ld 2.43.1, riscv32-esp-elf): runs `ld @link.rsp -o /out/firmware.elf` over an
 * in-memory SDK tree (MEMFS), i.e. the SDK's link-time cluster treeshaking (`--gc-sections` keeps only the
 * `wrap_*` cluster wrappers that device_manifest.o references).
 *
 * GNU ld keeps global state and ends with exit(), so every link gets a fresh instance of the once-compiled module.
 */

import { instantiateFrom, type EmscriptenFactory, type EmscriptenFS } from "./emscripten.ts";

export interface LdModule {
    FS: EmscriptenFS;
    callMain(args: string[]): number;
}

export interface LinkRequest {
    /** SDK files keyed by SDK-root-relative path (`link.rsp`, `lib/libcore.a`, `ld/memory.ld`, …). */
    files: ReadonlyMap<string, Uint8Array>;
    /** Files layered over `files` (e.g. the generated `manifest/device_manifest.o`). */
    overlay?: ReadonlyMap<string, Uint8Array>;
    /** ld arguments; relative paths resolve against the SDK root. Default: `@link.rsp -o /out/firmware.elf -Map=/out/firmware.map`. */
    args?: string[];
    /** Absolute output paths to return. Default: `/out/firmware.elf`, `/out/firmware.map`. */
    outputs?: string[];
}

export interface LinkResult {
    exitCode: number;
    outputs: Map<string, Uint8Array>;
    /** ld stdout + stderr lines. */
    log: string[];
    /** Wall time of ld's main() alone. */
    linkMs: number;
    /** Instantiation + MEMFS population. */
    setupMs: number;
}

export const SDK_ROOT = "/sdk";
export const DEFAULT_ELF = "/out/firmware.elf";
export const DEFAULT_MAP = "/out/firmware.map";

const now = () => performance.now();

function dirname(path: string) {
    const i = path.lastIndexOf("/");
    return i <= 0 ? "/" : path.slice(0, i);
}

export class WasmLinker {
    readonly #factory: EmscriptenFactory<LdModule>;
    readonly #wasm: WebAssembly.Module;

    constructor(factory: EmscriptenFactory<LdModule>, wasm: WebAssembly.Module) {
        this.#factory = factory;
        this.#wasm = wasm;
    }

    async link(request: LinkRequest): Promise<LinkResult> {
        const args = request.args ?? ["@link.rsp", "-o", DEFAULT_ELF, `-Map=${DEFAULT_MAP}`];
        const outputs = request.outputs ?? [DEFAULT_ELF, DEFAULT_MAP];
        const log: string[] = [];
        const t0 = now();
        const ld = await this.#factory({
            instantiateWasm: instantiateFrom(this.#wasm),
            print: line => log.push(line),
            printErr: line => log.push(line),
            quit: (_status, toThrow) => {
                throw toThrow;
            },
        });

        const merged = new Map(request.files);
        for (const [path, data] of request.overlay ?? []) {
            merged.set(path, data);
        }
        const dirs = new Set<string>(["/out"]);
        for (const path of merged.keys()) {
            dirs.add(dirname(`${SDK_ROOT}/${path}`));
        }
        for (const dir of dirs) {
            ld.FS.mkdirTree(dir);
        }
        for (const [path, data] of merged) {
            // canOwn: MEMFS references the caller's bytes instead of copying ~90 MB of archives (ld only reads them)
            ld.FS.writeFile(`${SDK_ROOT}/${path}`, data, { canOwn: true });
        }
        ld.FS.chdir(SDK_ROOT);
        const t1 = now();

        let exitCode: number;
        try {
            exitCode = ld.callMain(args);
        } catch (err) {
            log.push(`ld aborted: ${err instanceof Error ? err.message : String(err)}`);
            exitCode = 134;
        }
        const t2 = now();

        const files = new Map<string, Uint8Array>();
        if (exitCode === 0) {
            for (const path of outputs) {
                if (ld.FS.analyzePath(path).exists) {
                    files.set(path, ld.FS.readFile(path));
                }
            }
        }
        return { exitCode, outputs: files, log, linkMs: t2 - t1, setupMs: t1 - t0 };
    }
}

/** `wrap_*` cluster wrapper functions kept by `--gc-sections`, from an ld `-Map` file. */
export function linkedWrappers(mapText: string): string[] {
    const kept = new Set<string>();
    for (const m of mapText.matchAll(/^\s*\.text\.(wrap_[A-Za-z0-9_]+)/gm)) {
        kept.add(m[1]);
    }
    return [...kept].sort();
}

/** Replaces the device_manifest.o slot of link.rsp (DESIGN.md §2.1) with `manifestPath`. */
export function withManifest(linkRsp: string, manifestPath: string, placeholder = "manifest/device_manifest.o"): string {
    const lines = linkRsp.split("\n");
    const i = lines.findIndex(line => line.trim() === placeholder);
    if (i < 0) {
        throw new Error(`link.rsp has no "${placeholder}" line`);
    }
    lines[i] = manifestPath;
    return lines.join("\n");
}
