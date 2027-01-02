/** For Node.js, not loaded by the Rust host: evaluates a `device.ts`. */

import { resolve } from "node:path";
import { pathToFileURL } from "node:url";
import { getBuildWarnings } from "./builder.ts";
import type { DeviceBuildIR } from "./ir.ts";

/** Imports a `device.ts` (Node ≥ 22.18 strips its types) and returns its default-exported IR and build warnings. */
export async function loadDevice(path: string): Promise<{ ir: DeviceBuildIR; warnings: readonly string[] }> {
    const mod = (await import(pathToFileURL(resolve(path)).href)) as { default?: DeviceBuildIR };
    const ir = mod.default;
    if (!ir || ir.schemaVersion !== 1) {
        throw new Error(`${path} must \`export default defineDevice(...)\``);
    }
    return { ir, warnings: getBuildWarnings(ir) };
}
