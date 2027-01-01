/**
 * Typed bridge to crates/mf-wasm (wasm-bindgen `--target web` output, `mf_wasm.js` + `mf_wasm_bg.wasm`).
 *
 * The module is optional at build time: `import.meta.glob` matches nothing until it is generated, so packages/web
 * builds and runs standalone (IR diagnostics, device_manifest.o, ld.wasm link, elf2image fallbacks) and picks the
 * full pipeline up as soon as it exists:
 *
 *   npm run wasm:mf          # copies crates/mf-wasm/pkg → src/wasm/ (or builds it with wasm-pack when available)
 *
 * Export names are matched case/underscore-insensitively (`elf_to_esp32_bin` == `elfToEsp32Bin`), with a few
 * aliases each, so both snake_case and `js_name` camelCase bindings work. Expected contract (all optional):
 *
 *   generate_runtime(ir_json: string, modules_json: string) -> string   ES5 runtime, or JSON { es5, ... }
 *   build_logic_bundle(ir_json, bytecode: Uint8Array, bundle_seq: bigint, signing_seed: Uint8Array) -> Uint8Array
 *   emit_device_manifest(cluster_ids: Uint32Array) -> Uint8Array
 *   elf_to_esp32_bin(elf: Uint8Array, sdk_manifest_json: string) -> Uint8Array
 *   generate_fctry_nvs(public_key: Uint8Array, product_id: number, passcode?, discriminator?, product_name?: string, fabric?: Uint8Array) -> Uint8Array
 *   pack_ota_envelope(firmware: Uint8Array, logic: Uint8Array | undefined, signing_seed: Uint8Array) -> Uint8Array
 *   make_delta(base: Uint8Array, update: Uint8Array) -> Uint8Array
 *   pack_matter_ota(payload: Uint8Array, vendor_id, product_id, software_version, version_string) -> Uint8Array
 *   product_id_for_name(name: string) -> number
 *   public_key_from_seed(seed: Uint8Array) -> Uint8Array
 */

import { toHex } from "../util/format.ts";

type AnyFn = (...args: unknown[]) => unknown;

interface MfWasmModule {
    default?: (input?: unknown) => Promise<unknown>;
    [name: string]: unknown;
}

const CANDIDATES = {
    generateRuntime: ["generate_runtime", "ir_to_es5", "generate_runtime_es5", "codegen_runtime"],
    buildLogicBundle: ["build_logic_bundle", "pack_logic_bundle", "build_logic", "encode_logic_bundle"],
    emitDeviceManifest: ["emit_device_manifest", "device_manifest"],
    elfToEsp32Bin: ["elf_to_esp32_bin", "elf_to_bin", "elf2image"],
    generateFctry: ["generate_fctry_nvs", "generate_fctry", "fctry_nvs", "build_fctry"],
    packOtaEnvelope: ["pack_ota_envelope", "pack_ota", "build_ota_envelope"],
    makeDelta: ["make_delta"],
    packMatterOta: ["pack_matter_ota", "wrap_matter_ota", "matter_ota"],
    clusterMask: ["cluster_mask"],
    chipIdForName: ["chip_id_for_name"],
    productIdForName: ["product_id_for_name"],
    publicKeyFromSeed: ["public_key_from_seed", "verifying_key_from_seed", "public_key"],
    version: ["version", "mf_wasm_version"],
} as const;

export type MfCapability = keyof typeof CANDIDATES;

export const MF_WASM_INSTRUCTIONS =
    "crates/mf-wasm is not integrated yet: run `npm run wasm:mf` in packages/web " +
    "(wasm-pack build crates/mf-wasm --target web, then copy pkg/mf_wasm* to packages/web/src/wasm/) and reload.";

const normalize = (name: string) => name.replace(/_/g, "").toLowerCase();

// Generated output, copied into src/wasm/ (preferred) or straight from the crate's wasm-pack pkg/ directory.
const loaders = import.meta.glob<MfWasmModule>(["./mf_wasm.js", "../../../../crates/mf-wasm/pkg/mf_wasm.js"]);

export interface ExtraModuleSource {
    path: string;
    source: string;
}

export class MfWasm {
    readonly source: string;
    readonly #fns = new Map<MfCapability, AnyFn>();

    private constructor(mod: MfWasmModule, source: string) {
        this.source = source;
        const exports = new Map<string, AnyFn>();
        for (const [name, value] of Object.entries(mod)) {
            if (typeof value === "function" && name !== "default") {
                exports.set(normalize(name), value as AnyFn);
            }
        }
        for (const [capability, names] of Object.entries(CANDIDATES) as [MfCapability, readonly string[]][]) {
            const fn = names.map(n => exports.get(normalize(n))).find(Boolean);
            if (fn) {
                this.#fns.set(capability, fn);
            }
        }
    }

    /** Loads and initializes mf-wasm, or returns undefined (with the reason) when it is not available. */
    static async load(): Promise<{ mf?: MfWasm; reason?: string }> {
        const entries = Object.entries(loaders).sort(([a], [b]) => (a.startsWith("./") ? -1 : b.startsWith("./") ? 1 : 0));
        if (!entries.length) {
            return { reason: MF_WASM_INSTRUCTIONS };
        }
        const [path, load] = entries[0];
        try {
            const mod = await load();
            await mod.default?.();
            return { mf: new MfWasm(mod, path) };
        } catch (err) {
            return { reason: `loading ${path} failed: ${err instanceof Error ? err.message : String(err)}` };
        }
    }

    has(capability: MfCapability): boolean {
        return this.#fns.has(capability);
    }

    capabilities(): MfCapability[] {
        return [...this.#fns.keys()];
    }

    #call<T>(capability: MfCapability, ...args: unknown[]): T {
        const fn = this.#fns.get(capability);
        if (!fn) {
            throw new Error(`mf-wasm (${this.source}) exports no ${CANDIDATES[capability].join(" / ")}`);
        }
        return fn(...args) as T;
    }

    version(): string | undefined {
        return this.has("version") ? String(this.#call("version")) : undefined;
    }

    /** IR → strict ES5 runtime (`runtime.es5.js`), bundling the `.device.ts` driver modules. */
    generateRuntime(irJson: string, modules: Record<string, ExtraModuleSource>): string {
        const out = this.#call<unknown>("generateRuntime", irJson, JSON.stringify(modules));
        if (typeof out === "string") {
            const trimmed = out.trimStart();
            if (trimmed.startsWith("{")) {
                const parsed = JSON.parse(trimmed) as { es5?: string };
                if (typeof parsed.es5 === "string") {
                    return parsed.es5;
                }
            }
            return out;
        }
        if (out && typeof out === "object" && typeof (out as { es5?: unknown }).es5 === "string") {
            return (out as { es5: string }).es5;
        }
        throw new Error("mf-wasm generate_runtime returned neither ES5 text nor { es5 }");
    }

    /** Signed `logic.lbc` (DESIGN.md §2.2) around canonical 32-bit bytecode. */
    buildLogicBundle(irJson: string, bytecode: Uint8Array, bundleSeq: bigint, signingSeed: Uint8Array, bcVersion = 1): Uint8Array {
        const seq = Number(bundleSeq & 0xffffffffn);
        return bytes(this.#call("buildLogicBundle", irJson, bytecode, toHex(signingSeed), seq, bcVersion));
    }

    emitDeviceManifest(clusterIds: readonly number[]): Uint8Array {
        return bytes(this.#call("emitDeviceManifest", Uint32Array.from(clusterIds)));
    }

    clusterMask(clusterIds: readonly number[]): number {
        return Number(this.#call("clusterMask", Uint32Array.from(clusterIds)));
    }

    chipIdForName(chip: string): number {
        return Number(this.#call("chipIdForName", chip));
    }

    elfToEsp32Bin(elf: Uint8Array, sdkManifestJson: string): Uint8Array {
        return bytes(this.#call("elfToEsp32Bin", elf, sdkManifestJson));
    }

    /**
     * `fctry` NVS partition image holding `mf/logic_pubkey`, `mf/product_id`, optional commissioning credentials and the
     * optional Matter ProductName `mf/product_name`.
     */
    generateFctry(publicKey: Uint8Array, productId: number, passcode?: number, discriminator?: number, productName?: string, fabric?: Uint8Array): Uint8Array {
        return bytes(this.#call("generateFctry", publicKey, productId, passcode, discriminator, productName, fabric));
    }

    /** Signed `MFOT` (firmware + logic) or `MFFW` (firmware only) envelope. */
    packOtaEnvelope(
        firmware: Uint8Array,
        logic: Uint8Array | undefined,
        signingSeed: Uint8Array,
        otaSeq: number,
        chipId: number,
        productId: number,
        clusterMask: number,
    ): Uint8Array {
        const kind = logic && logic.length > 0 ? "MFOT" : "MFFW";
        const logicBytes = logic ?? new Uint8Array(0);
        return bytes(this.#call("packOtaEnvelope", kind, firmware, logicBytes, toHex(signingSeed), otaSeq, chipId, productId, clusterMask));
    }

    /** A signed MFOT / MFFW as the difference to the firmware.bin that the device runs. */
    makeDelta(base: Uint8Array, update: Uint8Array): Uint8Array {
        return bytes(this.#call("makeDelta", base, update));
    }

    /** CSA Matter OTA image (`0x1BEEF11E`) around a signed MFFW / MFOT payload. */
    packMatterOta(payload: Uint8Array, vendorId: number, productId: number, softwareVersion: number, versionString: string): Uint8Array {
        return bytes(this.#call("packMatterOta", payload, vendorId, productId, softwareVersion, versionString));
    }

    productIdForName(name: string): number {
        return Number(this.#call("productIdForName", name));
    }

    publicKeyFromSeed(seed: Uint8Array): Uint8Array {
        return bytes(this.#call("publicKeyFromSeed", seed));
    }
}

function bytes(value: unknown): Uint8Array {
    if (value instanceof Uint8Array) {
        return value;
    }
    if (Array.isArray(value)) {
        return Uint8Array.from(value as number[]);
    }
    throw new Error("mf-wasm returned a non-byte value");
}
