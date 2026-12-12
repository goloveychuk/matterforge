/**
 * Node.js helpers (not loaded by the rquickjs host): evaluate a `device.ts` and resolve device module specifiers.
 */

import { createRequire } from "node:module";
import { resolve } from "node:path";
import { pathToFileURL } from "node:url";
import { getBuildWarnings, setModuleResolver, type ModuleResolver } from "./builder.ts";
import type { DeviceBuildIR } from "./ir.ts";

/** Resolves device module specifiers the way Node would from `fromPath`. */
export function nodeModuleResolver(fromPath: string): ModuleResolver {
    const require = createRequire(resolve(fromPath));
    return specifier => require.resolve(specifier);
}

/** Imports a `device.ts` (Node ≥ 22.18 strips its types) and returns its default-exported IR and build warnings. */
export async function loadDevice(path: string): Promise<{ ir: DeviceBuildIR; warnings: readonly string[] }> {
    setModuleResolver(nodeModuleResolver(path));
    try {
        const mod = (await import(pathToFileURL(resolve(path)).href)) as { default?: DeviceBuildIR };
        const ir = mod.default;
        if (!ir || ir.schemaVersion !== 1) {
            throw new Error(`${path} must \`export default defineDevice(...)\``);
        }
        return { ir, warnings: getBuildWarnings(ir) };
    } finally {
        setModuleResolver(undefined);
    }
}
