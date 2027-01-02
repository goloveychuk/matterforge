/** crates/mf-wasm: the browser's build of crates/mf-build. Made by crates/mf-wasm/build-pkg.sh. */

export interface MfBuild {
    /** The ES5 script for mquickjs.wasm. */
    runtime(): string;
    logic(bytecode: Uint8Array, version: number): void;
    linkObject(sdkManifestJson: string): Uint8Array;
    /** Returns the report, as JSON. */
    finish(elf: Uint8Array): string;
    file(name: string): Uint8Array | undefined;
    free(): void;
}

export interface MfWasm {
    default(): Promise<unknown>;
    Build: new (irJson: string, seed: Uint8Array, sequence: number, productId: number | undefined, passcode: number, discriminator: number) => MfBuild;
    public_key_from_seed(seed: Uint8Array): Uint8Array;
}

let loading: Promise<MfWasm> | undefined;

async function load(): Promise<MfWasm> {
    try {
        // @ts-ignore -- generated
        const mf = (await import("../../../../crates/mf-wasm/pkg/mf_wasm.js")) as MfWasm;
        await mf.default();
        return mf;
    } catch (err) {
        loading = undefined;
        throw new Error(`mf_wasm.js is missing: run crates/mf-wasm/build-pkg.sh and build the page again (${err instanceof Error ? err.message : String(err)})`);
    }
}

export const loadMfWasm = (): Promise<MfWasm> => (loading ??= load());
