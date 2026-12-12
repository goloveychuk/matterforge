/**
 * Browser-native `device.ts` evaluator: strips the TypeScript (sucrase, line numbers preserved), rewires its imports
 * to the bundled `@matterforge/sdk` + `@matterforge/driver-*` modules and imports it as an ES module. `defineDevice`
 * itself validates pins/buses and runs the @matter/model (Matter 1.6.1) conformance check
 * (packages/sdk/dist/matter-model.bundle.js), so the result is the same IR the Rust host produces.
 *
 * Runs inside src/dsl/dsl.worker.ts so a runaway `device.ts` can be terminated.
 */

import * as sdk from "@matterforge/sdk";
import * as bme280 from "@matterforge/driver-bme280";
import * as irAc from "@matterforge/driver-ir-ac";
import * as sht4x from "@matterforge/driver-sht4x";
import * as smartSwitch from "@matterforge/driver-smart-switch";
import { init as initLexer, parse as parseImports } from "es-module-lexer";
import { transform } from "sucrase";
import { resolveDeviceModule } from "./device-modules.ts";

export const HOST_MODULES: Readonly<Record<string, object>> = {
    "@matterforge/sdk": sdk,
    "@matterforge/driver-bme280": bme280,
    "@matterforge/driver-sht4x": sht4x,
    "@matterforge/driver-ir-ac": irAc,
    "@matterforge/driver-smart-switch": smartSwitch,
};

export interface Diagnostic {
    severity: "error" | "warning";
    message: string;
    /** 1-based position in device.ts, when known. */
    line?: number;
    column?: number;
}

export type EvalResult =
    | { ok: true; ir: sdk.DeviceBuildIR; warnings: string[]; ms: number }
    | { ok: false; diagnostics: Diagnostic[]; ms: number };

declare global {
    var __mfWebModules: Readonly<Record<string, object>> | undefined;
}

const IDENT = /^[A-Za-z_$][\w$]*$/;
const shimUrls = new Map<string, string>();

function shimUrl(specifier: string): string {
    let url = shimUrls.get(specifier);
    if (!url) {
        const mod = HOST_MODULES[specifier] as Record<string, unknown>;
        const names = Object.keys(mod).filter(n => n !== "default" && IDENT.test(n));
        const src =
            `const m = globalThis.__mfWebModules[${JSON.stringify(specifier)}];\n` +
            names.map(n => `export const ${n} = m.${n};`).join("\n") +
            ("default" in mod ? "\nexport default m.default;\n" : "\n");
        url = URL.createObjectURL(new Blob([src], { type: "text/javascript" }));
        shimUrls.set(specifier, url);
    }
    return url;
}

class UserError extends Error {
    line?: number;
    column?: number;
}

/** TS → JS with imports pointing at the host module shims. */
async function compile(source: string): Promise<string> {
    let js: string;
    try {
        js = transform(source, { transforms: ["typescript"], disableESTransforms: true, filePath: "device.ts" }).code;
    } catch (err) {
        const e = new UserError(`TypeScript syntax error: ${(err as Error).message}`);
        const loc = (err as { loc?: { line: number; column: number } }).loc;
        if (loc) {
            e.line = loc.line;
            e.column = loc.column + 1;
        }
        throw e;
    }
    await initLexer();
    const [imports] = parseImports(js);
    let out = js;
    for (const imp of [...imports].reverse()) {
        if (imp.type === "dynamic") {
            throw new UserError("device.ts cannot use dynamic import()");
        }
        if (imp.type === "import-meta") {
            continue;
        }
        const specifier = imp.specifier;
        if (!(specifier in HOST_MODULES)) {
            const e = new UserError(
                `cannot import "${specifier}" in the browser IDE; available: ${Object.keys(HOST_MODULES).join(", ")}`,
            );
            e.line = js.slice(0, imp.start).split("\n").length;
            throw e;
        }
        out = out.slice(0, imp.start) + shimUrl(specifier) + out.slice(imp.end);
    }
    return out;
}

/** Position of the first stack frame inside the evaluated module. */
function userFrame(err: unknown, moduleUrl: string): { line?: number; column?: number } {
    const stack = (err as Error)?.stack ?? "";
    const escaped = moduleUrl.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
    const m = new RegExp(`${escaped}:(\\d+):(\\d+)`).exec(stack);
    return m ? { line: Number(m[1]), column: Number(m[2]) } : {};
}

function toDiagnostics(err: unknown, moduleUrl: string): Diagnostic[] {
    if (err instanceof UserError) {
        return [{ severity: "error", message: err.message, line: err.line, column: err.column }];
    }
    if (err instanceof sdk.MatterValidationError) {
        return err.issues.map(issue => ({ severity: "error" as const, message: `Matter 1.6.1: ${issue}` }));
    }
    const where = userFrame(err, moduleUrl);
    const name = err instanceof Error ? err.name : "Error";
    const message = (err instanceof Error ? err.message : String(err)).split(moduleUrl).join("device.ts");
    return [{ severity: "error", message: name === "MatterForgeError" || name === "Error" ? message : `${name}: ${message}`, ...where }];
}

export async function evaluateDevice(source: string): Promise<EvalResult> {
    const t0 = performance.now();
    globalThis.__mfWebModules = HOST_MODULES;
    let moduleUrl = "";
    sdk.setModuleResolver(resolveDeviceModule);
    try {
        const js = await compile(source);
        moduleUrl = URL.createObjectURL(new Blob([js], { type: "text/javascript" }));
        const mod = (await import(/* @vite-ignore */ moduleUrl)) as { default?: sdk.DeviceBuildIR };
        const ir = mod.default;
        if (!ir || typeof ir !== "object" || ir.schemaVersion !== sdk.IR_SCHEMA_VERSION) {
            throw new UserError("device.ts must `export default defineDevice(...)`");
        }
        const warnings = sdk.getBuildWarnings(ir).map(w => w.split(moduleUrl).join("device.ts"));
        return { ok: true, ir: JSON.parse(JSON.stringify(ir)), warnings, ms: performance.now() - t0 };
    } catch (err) {
        return { ok: false, diagnostics: toDiagnostics(err, moduleUrl), ms: performance.now() - t0 };
    } finally {
        sdk.setModuleResolver(undefined);
        if (moduleUrl) {
            URL.revokeObjectURL(moduleUrl);
        }
    }
}
