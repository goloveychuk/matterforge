/**
 * Explicit-`env` lambdas (Option M2): the function body is captured with `fn.toString()` and everything it may use from
 * the host is passed in a flat, serializable `env` object. No AST is walked on the host.
 */

import { MatterForgeError } from "./errors.ts";
import type { EnvValueIR } from "./ir.ts";

export const HANDLE = Symbol.for("@matterforge/sdk.handle");

export interface HandleInfo {
    readonly type: "ep" | "bus";
    readonly id: number;
    /** Identity of the `defineDevice` run that created the handle. */
    readonly owner: object;
    readonly describe: string;
}

export function handleInfo(value: unknown): HandleInfo | undefined {
    if (typeof value === "object" && value !== null && HANDLE in value) {
        return (value as { [HANDLE]: HandleInfo })[HANDLE];
    }
    return undefined;
}

/** Converts a lambda `env` to IR: primitives stay, endpoint/bus handles become `{ __mf_ep }` / `{ __mf_bus }`. */
export function serializeEnv(env: unknown, owner: object, where: string): { [key: string]: EnvValueIR } {
    if (typeof env !== "object" || env === null || Array.isArray(env)) {
        throw new MatterForgeError(`${where}: env must be a plain object such as { light, limitC: 28 }`);
    }
    const out: { [key: string]: EnvValueIR } = {};
    for (const key of Object.keys(env)) {
        const value = (env as Record<string, unknown>)[key];
        const at = `${where}: env.${key}`;
        if (value === null || typeof value === "string" || typeof value === "boolean") {
            out[key] = value;
            continue;
        }
        if (typeof value === "number") {
            if (!Number.isFinite(value)) {
                throw new MatterForgeError(`${at} is ${value}; only finite numbers can be sent to the device`);
            }
            out[key] = value;
            continue;
        }
        const handle = handleInfo(value);
        if (handle) {
            if (handle.owner !== owner) {
                throw new MatterForgeError(`${at} is ${handle.describe} from a different defineDevice()`);
            }
            out[key] = handle.type === "ep" ? { __mf_ep: handle.id } : { __mf_bus: handle.id };
            continue;
        }
        if (value === undefined) {
            throw new MatterForgeError(`${at} is undefined; pass null or leave the key out`);
        }
        if (typeof value === "function") {
            throw new MatterForgeError(
                `${at} is a function; lambdas run on the device and cannot call host functions — move the logic into the lambda body`,
            );
        }
        throw new MatterForgeError(
            `${at} is ${Array.isArray(value) ? "an array" : `a ${typeof value}`}; env values must be numbers, strings, booleans, null or endpoint/bus handles`,
        );
    }
    return out;
}

/**
 * Captures a lambda as a standalone function expression. Arrow functions and `function` expressions are kept as
 * written; method shorthand (`onClick(ctx, env) {}`) is turned into a `function` expression.
 */
export function captureSource(fn: unknown, where: string): string {
    if (typeof fn !== "function") {
        throw new MatterForgeError(`${where}: expected a function (ctx, env, value) => { ... }`);
    }
    let source = Function.prototype.toString.call(fn).trim();
    if (/\{\s*\[native code\]\s*\}$/.test(source)) {
        throw new MatterForgeError(`${where}: built-in or bound functions cannot run on the device; pass an inline function`);
    }
    if (/^async\b/.test(source)) {
        throw new MatterForgeError(`${where}: async functions are not supported on the device; use ctx.after() for delays`);
    }
    if (/^class\b/.test(source)) {
        throw new MatterForgeError(`${where}: expected a function, got a class`);
    }
    if (/^function\s*\*/.test(source) || /^\*/.test(source)) {
        throw new MatterForgeError(`${where}: generator functions are not supported on the device`);
    }
    const isArrow = /^(?:\([^)]*\)|[A-Za-z_$][\w$]*)\s*=>/.test(source);
    if (!isArrow && !/^function\b/.test(source)) {
        // Method shorthand: `name(args) { ... }` or `"quoted name"(args) { ... }`
        source = source.replace(/^(?:[A-Za-z_$][\w$]*|"[^"]*"|'[^']*'|\[[^\]]*\])\s*\(/, "function (");
    }
    checkCompiles(source, where);
    return source;
}

/** Compiles `source` in isolation when the host allows `Function`, so a broken capture fails at build time. */
function checkCompiles(source: string, where: string) {
    try {
        new Function(`return (${source});`);
    } catch (error) {
        // Anything but a SyntaxError means the host forbids code generation; crates/mf-js reports syntax errors then
        if (error instanceof SyntaxError) {
            throw new MatterForgeError(
                `${where}: the lambda is not a standalone function expression (${error.message}):\n${source}`,
            );
        }
    }
}

export type ValueConversion = "centi" | "milli" | "bool";

/** Wraps a captured lambda so it receives a converted value instead of the raw Matter attribute value. */
export function wrapConversion(source: string, conversion: ValueConversion | undefined): string {
    switch (conversion) {
        case undefined:
            return source;
        case "centi":
            return `function (ctx, env, raw) { return (${source})(ctx, env, raw === null ? null : raw / 100); }`;
        case "milli":
            return `function (ctx, env, raw) { return (${source})(ctx, env, raw === null ? null : raw / 1000); }`;
        case "bool":
            return `function (ctx, env, raw) { return (${source})(ctx, env, (raw & 1) === 1); }`;
    }
}
