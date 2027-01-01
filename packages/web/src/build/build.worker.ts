/** Builds in the browser: crates/mf-build as wasm, with mquickjs.wasm and ld.wasm in between. */

import { BASE } from "../base.ts";
import { DEVICE_MODULES } from "../dsl/device-modules.ts";
import { FLASH, type TargetId } from "../targets.ts";
import { loadMfWasm } from "../wasm/mf-wasm.ts";
import type { BuildReport, StepId } from "./builder.ts";
import { compileWasm, type EmscriptenFactory } from "./emscripten.ts";
import { WasmLinker, type LdModule } from "./ld.ts";
import { MqjsCompiler, type MqjsModule } from "./mqjs.ts";
import type { BuildRequest, WorkerMessage, WorkerRequest } from "./protocol.ts";
import { loadSdk, readCachedArchive, sdkPin } from "./sdk-cache.ts";

const scope = self as unknown as {
    onmessage: ((ev: MessageEvent<WorkerRequest>) => void) | null;
    postMessage(message: WorkerMessage, transfer?: Transferable[]): void;
};

const MANIFEST_SLOT = "manifest/device_manifest.o";

async function loadTool<M>(name: string): Promise<{ factory: EmscriptenFactory<M>; wasm: WebAssembly.Module }> {
    const url = (file: string) => new URL(`wasm/${file}`, BASE).href;
    try {
        const { default: factory } = (await import(url(`${name}.mjs`))) as { default: EmscriptenFactory<M> };
        return { factory, wasm: await compileWasm(await fetch(url(`${name}.wasm`))) };
    } catch (err) {
        throw new Error(`${name}.wasm is missing: run scripts/build-wasm-tools.sh and build the page again (${(err as Error).message})`);
    }
}

/** Loads once, and again after a failure. */
function once<T>(load: () => Promise<T>): () => Promise<T> {
    let loading: Promise<T> | undefined;
    return () =>
        (loading ??= load().catch(err => {
            loading = undefined;
            throw err;
        }));
}

const mqjs = once(() => loadTool<MqjsModule>("mquickjs").then(t => MqjsCompiler.create(t.factory, t.wasm)));
const linker = once(() => loadTool<LdModule>("ld").then(t => new WasmLinker(t.factory, t.wasm)));

async function build(req: BuildRequest) {
    const start = performance.now();
    const step = async <T>(name: StepId, work: () => Promise<[T, string]>): Promise<T> => {
        const t0 = performance.now();
        const show = (status: "running" | "done" | "failed", detail?: string) =>
            scope.postMessage({ type: "step", id: req.id, step: { step: name, status, detail, ms: performance.now() - t0 } });
        show("running");
        try {
            const [value, detail] = await work();
            show("done", detail);
            return value;
        } catch (err) {
            show("failed", (err as Error).message);
            throw err;
        }
    };

    const mf = await loadMfWasm();
    const device = new mf.Build(JSON.stringify(req.ir), req.seed, req.sequence, req.productId, req.passcode, req.discriminator);
    try {
        const es5 = await step("runtime", async () => {
            const es5 = device.runtime(JSON.stringify(DEVICE_MODULES));
            return [es5, `${es5.length} B of ES5`];
        });
        const bytecode = await step("bytecode", async () => {
            const compiler = await mqjs();
            const bytecode = compiler.compile(es5);
            compiler.smokeTest(bytecode.bytes);
            return [bytecode, `${bytecode.bytes.length} B for the 32-bit VM`];
        });
        await step("logic", async () => {
            device.logic(bytecode.bytes, bytecode.version);
            return [undefined, `${device.file("logic.lbc")!.length} B, sequence ${req.sequence}`];
        });
        const sdk = await step("sdk", async () => {
            const pin = sdkPin(req.target);
            if (!pin) {
                throw new Error(`this page was built without the SDK ${req.target}: run scripts/package-web-sdk.sh and build the page again`);
            }
            const sdk = await loadSdk(pin, (done, all) =>
                scope.postMessage({
                    type: "step",
                    id: req.id,
                    step: { step: "sdk", status: "running", progress: done / all, detail: `${(done / 1e6).toFixed(1)} of ${(all / 1e6).toFixed(1)} MB` },
                }),
            );
            return [sdk, `${req.target}, from ${sdk.source}`];
        });
        const elf = await step("link", async () => {
            const object = device.linkObject(sdk.manifestJson);
            const slot = (JSON.parse(sdk.manifestJson) as { manifest_placeholder?: string }).manifest_placeholder ?? MANIFEST_SLOT;
            const linked = await (await linker()).link({
                files: sdk.files,
                overlay: new Map([[slot, object]]),
                args: ["@link.rsp", "-o", "/out/firmware.elf"],
                outputs: ["/out/firmware.elf"],
            });
            const elf = linked.outputs.get("/out/firmware.elf");
            if (linked.exitCode !== 0 || !elf) {
                throw new Error(`ld ended with ${linked.exitCode}:\n${linked.log.slice(-25).join("\n")}`);
            }
            for (const line of linked.log) {
                scope.postMessage({ type: "log", text: `ld: ${line}` });
            }
            return [elf, `${elf.length} B, ld ${linked.linkMs.toFixed(0)} ms`];
        });
        const report = await step("image", async () => {
            const report = JSON.parse(device.finish(elf)) as BuildReport;
            return [report, `${report.firmwareBytes} B, ${report.otaSlotBytes - report.firmwareBytes} B free`];
        });

        const files: { name: string; offset?: number; data: Uint8Array }[] = [
            { name: "firmware.bin", offset: FLASH.ota0, data: device.file("firmware.bin")! },
            { name: "logic.lbc", offset: FLASH.logicA, data: device.file("logic.lbc")! },
            { name: "fctry.bin", offset: FLASH.fctry, data: device.file("fctry.bin")! },
            { name: "update.ota", data: device.file("update.ota")! },
            { name: "firmware.elf", data: elf },
        ];
        const { flash } = JSON.parse(sdk.manifestJson) as { flash: { files: Record<string, string> } };
        for (const [name, offset] of Object.entries(flash.files)) {
            const data = sdk.files.get(name);
            if (data && name !== "firmware.bin") {
                files.push({ name, offset: Number(offset), data: data.slice() });
            }
        }
        scope.postMessage({ type: "done", id: req.id, report, totalMs: performance.now() - start, files }, [...new Set(files.map(f => f.data.buffer as ArrayBuffer))]);
    } finally {
        device.free();
    }
}

async function warmUp(target: TargetId) {
    for (const load of [mqjs, linker, loadMfWasm]) {
        void load().catch(() => undefined); // a build tells
    }
    const pin = sdkPin(target);
    const cached = pin && (await readCachedArchive(pin));
    scope.postMessage({ type: "sdk", target, state: cached ? "cached" : "missing", bytes: pin?.bytes });
}

scope.onmessage = ev => {
    const req = ev.data;
    if (req.type === "warmup") {
        void warmUp(req.target);
        return;
    }
    build(req).catch((err: unknown) => scope.postMessage({ type: "failed", id: req.id, error: err instanceof Error ? err.message : String(err) }));
};
