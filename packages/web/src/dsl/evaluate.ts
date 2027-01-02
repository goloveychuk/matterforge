/**
 * Evaluates `device.ts` in the browser: strips the types (sucrase, line numbers preserved), points its import of
 * `@matterforge/sdk` at the copy in this page and imports it as an ES module. The result is the same IR as that of the Rust
 * host.
 *
 * Runs inside src/dsl/dsl.worker.ts so a runaway `device.ts` can be terminated.
 */

import * as sdk from "@matterforge/sdk";
import { init as initLexer, parse as parseImports } from "es-module-lexer";
import { transform } from "sucrase";

const SDK = "@matterforge/sdk";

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
    var __mfSdk: typeof sdk | undefined;
}

let sdkUrl: string | undefined;

/** A module that exports what this page has as the SDK. */
function makeSdkUrl(): string {
    const src = Object.keys(sdk).map(name => `export const ${name} = globalThis.__mfSdk.${name};`);
    return URL.createObjectURL(new Blob([src.join("\n")], { type: "text/javascript" }));
}

class UserError extends Error {
    line?: number;
    column?: number;
}

/** TS → JS that imports the SDK of this page. */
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
        if (specifier !== SDK) {
            const e = new UserError(`cannot import "${specifier}" here: everything is in "${SDK}", the drivers too`);
            e.line = js.slice(0, imp.start).split("\n").length;
            throw e;
        }
        out = out.slice(0, imp.start) + (sdkUrl ??= makeSdkUrl()) + out.slice(imp.end);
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
    globalThis.__mfSdk = sdk;
    let moduleUrl = "";
    try {
        const js = await compile(source);
        moduleUrl = URL.createObjectURL(new Blob([js], { type: "text/javascript" }));
        const mod = (await import(moduleUrl)) as { default?: sdk.DeviceBuildIR };
        const ir = mod.default;
        if (!ir || typeof ir !== "object" || ir.schemaVersion !== sdk.IR_SCHEMA_VERSION) {
            throw new UserError("device.ts must `export default defineDevice(...)`");
        }
        const warnings = sdk.getBuildWarnings(ir).map(w => w.split(moduleUrl).join("device.ts"));
        return { ok: true, ir: JSON.parse(JSON.stringify(ir)), warnings, ms: performance.now() - t0 };
    } catch (err) {
        return { ok: false, diagnostics: toDiagnostics(err, moduleUrl), ms: performance.now() - t0 };
    } finally {
        if (moduleUrl) {
            URL.revokeObjectURL(moduleUrl);
        }
    }
}
