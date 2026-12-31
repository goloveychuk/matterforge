/**
 * In-browser MatterForge build pipeline (Web Worker):
 *
 *   IR ─ mf-wasm ─▶ runtime.es5.js ─ mquickjs.wasm ─▶ base_addr==0 32-bit bytecode ─ mf-wasm ─▶ logic.lbc, fctry.bin
 *   /sdks/<target>.tar.gz (OPFS / IndexedDB cache) ─▶ MEMFS ─ ld.wasm @link.rsp + device_manifest.o ─▶ firmware.elf
 *   firmware.elf ─ elf_to_esp32_bin ─▶ firmware.bin ─ mf-wasm ─▶ update.ota (MFOT) / logic.ota (CSA 0x1BEEF11E)
 *
 * Steps mf-wasm owns are skipped (with build instructions) until crates/mf-wasm is integrated; device_manifest.o and
 * elf2image fall back to the byte-identical TypeScript ports in src/toolchain/.
 */

import { FLASH, type TargetId } from "../targets.ts";
import { DEVICE_MODULES } from "../dsl/device-modules.ts";
import { elfSizeReport, parseElf32 } from "../toolchain/elf.ts";
import { elf2image, elf2imageOptionsFromArgs } from "../toolchain/elf2image.ts";
import { compileWasm, type EmscriptenFactory } from "../toolchain/emscripten.ts";
import { linkedWrappers, WasmLinker, type LdModule } from "../toolchain/ld.ts";
import { requiredSdkFeatures, sdkLimitErrors } from "../toolchain/limits.ts";
import { emitDeviceManifest, manifestClusters } from "../toolchain/manifest.ts";
import { MqjsCompiler, type MqjsModule } from "../toolchain/mqjs.ts";
import { MfWasm } from "../wasm/mf-wasm.ts";
import type { BuildArtifacts, BuildReport, BuildRequest, StepId, StepStatus, WorkerMessage, WorkerRequest } from "./protocol.ts";
import { fetchSdkIndex, loadSdk, readCachedArchive, type LoadedSdk } from "./sdk-cache.ts";

const scope = self as unknown as {
    onmessage: ((ev: MessageEvent<WorkerRequest>) => void) | null;
    postMessage(message: WorkerMessage, transfer?: Transferable[]): void;
};

const post = (message: WorkerMessage, transfer?: Transferable[]) => scope.postMessage(message, transfer);

const BUILD_TOOLS_HINT = "run `scripts/build-wasm-tools.sh` (Docker emscripten/emsdk) to produce public/wasm/";
const SDK_HINT = "run `npm run sdks` (packs dist/sdks/<target> from scripts/package-sdk.sh into public/sdks/)";

function wasmUrl(file: string): string {
    return new URL(`wasm/${file}`, new URL(import.meta.env.BASE_URL, self.location.origin)).href;
}

async function loadTool<M>(name: string): Promise<{ factory: EmscriptenFactory<M>; wasm: WebAssembly.Module }> {
    let factory: EmscriptenFactory<M>;
    try {
        factory = ((await import(/* @vite-ignore */ wasmUrl(`${name}.mjs`))) as { default: EmscriptenFactory<M> }).default;
    } catch (err) {
        throw new Error(`public/wasm/${name}.mjs is missing: ${BUILD_TOOLS_HINT} (${(err as Error).message})`);
    }
    const res = await fetch(wasmUrl(`${name}.wasm`));
    if (!res.ok) {
        throw new Error(`public/wasm/${name}.wasm is missing: ${BUILD_TOOLS_HINT}`);
    }
    return { factory, wasm: await compileWasm(res) };
}

let mqjsPromise: Promise<MqjsCompiler> | undefined;
let linkerPromise: Promise<WasmLinker> | undefined;
let mfPromise: Promise<{ mf?: MfWasm; reason?: string }> | undefined;

const mqjs = () =>
    (mqjsPromise ??= loadTool<MqjsModule>("mquickjs").then(t => MqjsCompiler.create(t.factory, t.wasm))).catch(err => {
        mqjsPromise = undefined;
        throw err;
    });
const linker = () =>
    (linkerPromise ??= loadTool<LdModule>("ld").then(t => new WasmLinker(t.factory, t.wasm))).catch(err => {
        linkerPromise = undefined;
        throw err;
    });
const mfWasm = () => (mfPromise ??= MfWasm.load());

async function sdkFor(target: TargetId, onProgress: (done: number, total: number) => void): Promise<LoadedSdk> {
    const index = await fetchSdkIndex();
    const entry = index?.sdks.find(s => s.target === target);
    if (!entry) {
        throw new Error(`no prebuilt SDK for ${target} at /sdks/${target}.tar.gz: ${SDK_HINT}`);
    }
    return loadSdk(entry, onProgress);
}

class StepFailed extends Error {}

async function build(req: BuildRequest) {
    const t0 = performance.now();
    const id = req.id;
    const ir = req.ir;
    const irJson = JSON.stringify(ir);
    const files: BuildArtifacts["files"] = {};
    const { mf, reason } = await mfWasm();
    const report: BuildReport = {
        target: req.target,
        sdkVersion: "",
        otaSlotBytes: FLASH.otaSlotBytes,
        logicSlotBytes: FLASH.logicSlotBytes,
        clustersLinked: [],
        requiredFeatures: requiredSdkFeatures(ir),
        totalMs: 0,
        mfWasm: { available: !!mf, source: mf?.source, reason, capabilities: mf?.capabilities() ?? [] },
    };

    const step = async <T>(name: StepId, fn: () => Promise<T> | T, detail?: (value: T) => string): Promise<T> => {
        const s0 = performance.now();
        post({ type: "step", id, step: name, status: "running" });
        try {
            const value = await fn();
            post({ type: "step", id, step: name, status: "done", ms: performance.now() - s0, detail: detail?.(value) });
            return value;
        } catch (err) {
            const message = err instanceof Error ? err.message : String(err);
            post({ type: "step", id, step: name, status: "failed", ms: performance.now() - s0, detail: message });
            throw new StepFailed(message);
        }
    };
    const skip = (name: StepId, why: string, status: StepStatus = "skipped") => post({ type: "step", id, step: name, status, detail: why });
    const needMf = (what: string) => `needs crates/mf-wasm (${what}) — ${reason ?? "export missing"}`;

    // 1. IR → ES5 runtime
    let es5: string | undefined;
    if (mf?.has("generateRuntime")) {
        es5 = await step("runtime", () => mf.generateRuntime(irJson, { ...DEVICE_MODULES }), v => `runtime.es5.js ${v.length} B`);
        report.es5Bytes = es5.length;
    } else {
        skip("runtime", needMf("generate_runtime"));
    }

    // 2. ES5 → canonical 32-bit bytecode (+ load/run smoke test on a 32-bit engine)
    let bytecode: Uint8Array | undefined;
    let bcVersion = 1;
    if (es5 !== undefined) {
        const source = es5;
        bytecode = await step(
            "bytecode",
            async () => {
                const compiler = await mqjs();
                const bc = compiler.compile(source);
                bcVersion = bc.version;
                compiler.smokeTest(bc.bytes);
                return bc.bytes;
            },
            v => `${v.length} B, magic 0xacfb v${bcVersion} base_addr 0, smoke test ok`,
        );
        report.bytecodeBytes = bytecode.length;
    } else {
        skip("bytecode", "no runtime.es5.js (mf-wasm codegen)");
    }

    // 3. Signed logic.lbc
    let logic: Uint8Array | undefined;
    if (bytecode && mf?.has("buildLogicBundle")) {
        const bc = bytecode;
        logic = await step(
            "logic",
            () => {
                const lbc = mf.buildLogicBundle(irJson, bc, req.bundleSeq, req.signingSeed, bcVersion);
                if (lbc.length > FLASH.logicSlotBytes) {
                    throw new Error(`logic.lbc is ${lbc.length} B, the logic slot holds ${FLASH.logicSlotBytes} B`);
                }
                return lbc;
            },
            v => `${v.length} B (${((v.length / FLASH.logicSlotBytes) * 100).toFixed(1)}% of 64 KiB), seq ${req.bundleSeq}`,
        );
        files["logic.lbc"] = { data: logic, offset: FLASH.logicA };
        report.logicBytes = logic.length;
    } else {
        skip("logic", bytecode ? needMf("build_logic_bundle") : "no bytecode");
    }

    // 4. fctry.bin (Ed25519 verify key + product id + product name)
    let productId = req.productId;
    if (productId === undefined && mf?.has("productIdForName")) {
        productId = mf.productIdForName(ir.name);
    }
    report.productId = productId;
    if (mf?.has("generateFctry") && productId !== undefined) {
        const pid = productId;
        const fctry = await step(
            "fctry",
            () => mf.generateFctry(req.publicKey, pid, req.passcode, req.discriminator, ir.displayName),
            v =>
                `${v.length} B NVS, product 0x${pid.toString(16)} "${ir.displayName}"` +
                (req.passcode !== undefined ? `, pin ${req.passcode} disc ${req.discriminator ?? 3840}` : ""),
        );
        files["fctry.bin"] = { data: fctry, offset: FLASH.fctry };
    } else {
        skip("fctry", needMf("generate_fctry_nvs"));
    }

    // 5. SDK archive → memory
    const sdk = await step(
        "sdk",
        () =>
            sdkFor(req.target, (done, total) =>
                post({ type: "step", id, step: "sdk", status: "running", progress: done / total, detail: `downloading ${(done / 1048576).toFixed(1)} / ${(total / 1048576).toFixed(1)} MiB` }),
            ),
        v => `${v.entry.target} (ESP-IDF ${v.manifest.idf_version}, esp_matter ${v.manifest.esp_matter_version}), ${v.files.size} files from ${v.source}`,
    );
    report.sdkVersion = `ESP-IDF ${sdk.manifest.idf_version} · esp_matter ${sdk.manifest.esp_matter_version}`;
    report.otaSlotBytes = sdk.manifest.ota_slot_bytes ?? FLASH.otaSlotBytes;
    if (sdk.manifest.radio !== ir.radio && !(ir.radio === "thread" && sdk.manifest.radio.startsWith("thread"))) {
        throw new StepFailed(`device.ts declares radio "${ir.radio}" but the ${req.target} SDK is ${sdk.manifest.radio}`);
    }
    const overLimit = sdkLimitErrors(sdk.manifest, {
        bytecodeBytes: bytecode?.length,
        endpointCount: ir.endpoints.length,
        features: report.requiredFeatures,
    });
    if (overLimit.length) {
        throw new StepFailed(overLimit.join("\n"));
    }

    // 6. device_manifest.o
    const clusterIds = [...new Set(ir.endpoints.flatMap(e => e.clusterIds))];
    const table = sdk.manifest.cluster_wrappers;
    const manifest = await step(
        "manifest",
        () => {
            const defs = manifestClusters(clusterIds, table);
            report.clustersLinked = defs.map(d => d.slug);
            return mf?.has("emitDeviceManifest") ? mf.emitDeviceManifest(clusterIds) : emitDeviceManifest(clusterIds, table);
        },
        v => `${v.length} B, ${report.clustersLinked.length} clusters${mf?.has("emitDeviceManifest") ? "" : " (TS emitter)"}`,
    );
    files["device_manifest.o"] = { data: manifest };

    // 7. Link: real GNU ld (wasm) over the SDK's archives — --gc-sections keeps only the referenced cluster wrappers
    const link = await step(
        "link",
        async () => {
            const ld = await linker();
            const res = await ld.link({ files: sdk.files, overlay: new Map([[sdk.manifest.manifest_placeholder ?? "manifest/device_manifest.o", manifest]]) });
            const elf = res.outputs.get("/out/firmware.elf");
            const map = res.outputs.get("/out/firmware.map");
            if (res.exitCode !== 0 || !elf) {
                throw new Error(`ld exited with ${res.exitCode}:\n${res.log.slice(-25).join("\n")}`);
            }
            for (const line of res.log) {
                post({ type: "log", id, level: "warn", text: `ld: ${line}` });
            }
            return { elf, wrappers: map ? linkedWrappers(new TextDecoder().decode(map)) : [], ms: res.linkMs };
        },
        v => `ld @link.rsp → firmware.elf ${v.elf.length} B in ${v.ms.toFixed(0)} ms, kept ${v.wrappers.length} wrap_*`,
    );
    report.linkMs = link.ms;
    report.elfBytes = link.elf.length;
    report.wrappersKept = link.wrappers;
    Object.assign(report, elfSizeReport(parseElf32(link.elf)));

    // 8. ESP app image
    const firmware = await step(
        "image",
        async () => {
            const bin = mf?.has("elfToEsp32Bin")
                ? mf.elfToEsp32Bin(link.elf, JSON.stringify(sdk.manifest))
                : await elf2image(link.elf, elf2imageOptionsFromArgs(sdk.manifest.chip, sdk.manifest.elf2image.args));
            if (bin.length > report.otaSlotBytes) {
                throw new Error(`firmware.bin is ${bin.length} B, ota_0 holds ${report.otaSlotBytes} B`);
            }
            return bin;
        },
        v => `firmware.bin ${v.length} B, ${report.otaSlotBytes - v.length} B headroom${mf?.has("elfToEsp32Bin") ? "" : " (TS elf2image)"}`,
    );
    report.firmwareBytes = firmware.length;
    report.headroomBytes = report.otaSlotBytes - firmware.length;
    files["firmware.bin"] = { data: firmware, offset: FLASH.ota0 };
    files["firmware.elf"] = { data: link.elf };
    for (const [name, offset] of Object.entries(sdk.manifest.flash.files)) {
        const data = sdk.files.get(name);
        if (data && name !== "firmware.bin") {
            files[name] = { data: data.slice(), offset: Number(offset) };
        }
    }

    // 9. OTA images for Home Assistant / Matter BDX
    if (mf?.has("packOtaEnvelope") && mf.has("packMatterOta") && productId !== undefined) {
        const pid = productId;
        await step(
            "ota",
            () => {
                const version = Number(req.bundleSeq & 0xffffffffn);
                const versionString = `${ir.name}-${req.bundleSeq}`;
                const chipId = mf.chipIdForName(sdk.manifest.chip);
                const cMask = mf.clusterMask(clusterIds);
                const combo = mf.packOtaEnvelope(firmware, logic, req.signingSeed, version, chipId, pid, cMask);
                // raw signed envelope: the body of the LAN push (POST /api/ota)
                files[logic ? "update.mfot" : "update.mffw"] = { data: combo };
                files["update.ota"] = { data: mf.packMatterOta(combo, req.vendorId, pid, version, versionString) };
                if (logic) {
                    files["logic.ota"] = { data: mf.packMatterOta(logic, req.vendorId, pid, version, versionString) };
                }
                return files["update.ota"].data;
            },
            v => `update.ota ${v.length} B (${logic ? "MFOT firmware + logic" : "MFFW firmware"})${logic ? `, logic.ota ${files["logic.ota"].data.length} B` : ""}`,
        );
    } else {
        skip("ota", needMf("pack_ota_envelope / pack_matter_ota"));
    }

    report.totalMs = performance.now() - t0;
    const transfer = Object.values(files).map(f => f.data.buffer as ArrayBuffer);
    post({ type: "done", id, ok: true, report, artifacts: { files } }, [...new Set(transfer)]);
}

async function warmup(target: TargetId) {
    void mqjs().catch(() => undefined);
    void linker().catch(() => undefined);
    void mfWasm();
    try {
        const index = await fetchSdkIndex();
        const entry = index?.sdks.find(s => s.target === target);
        if (!entry) {
            post({ type: "sdk", target, state: "missing", detail: SDK_HINT });
            return;
        }
        const cached = await readCachedArchive(entry);
        post({ type: "sdk", target, state: cached ? "cached" : "missing", bytes: entry.bytes, detail: cached ? `cached in ${cached.backend}` : "downloads on first build" });
    } catch (err) {
        post({ type: "sdk", target, state: "error", detail: (err as Error).message });
    }
}

scope.onmessage = ev => {
    const req = ev.data;
    if (req.type === "warmup") {
        void warmup(req.target);
        return;
    }
    build(req).catch(err => {
        post({ type: "done", id: req.id, ok: false, error: err instanceof Error ? err.message : String(err) });
    });
};
