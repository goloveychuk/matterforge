export class MatterForgeError extends Error {
    override name = "MatterForgeError";
}

/** Thrown by `validateMatterIR` (and so `defineDevice`) with one line per Matter violation. */
export class MatterValidationError extends MatterForgeError {
    override name = "MatterValidationError";
    readonly issues: readonly string[];

    constructor(issues: readonly string[]) {
        super(`Matter 1.6.1 validation failed:\n${issues.map(issue => `  - ${issue}`).join("\n")}`);
        this.issues = issues;
    }
}

const SDK_FRAME = /[\\/](?:packages[\\/]sdk[\\/]src|@matterforge[\\/]sdk)[\\/]|node:internal|<anonymous>|^\s*at (?:new )?Promise/;

/**
 * Best-effort `file:line:col` of the user code that called into the builder, for errors naming both sides of a
 * conflict. Works with V8 (Node) and QuickJS stack formats; empty when unavailable.
 */
export function callSite(): string {
    const stack = new Error().stack;
    if (!stack) {
        return "";
    }
    for (const line of stack.split("\n").slice(1)) {
        if (!/^\s*at /.test(line) || SDK_FRAME.test(line)) {
            continue;
        }
        const location = /\(([^()]+)\)\s*$/.exec(line)?.[1] ?? line.replace(/^\s*at\s+/, "");
        return location.replace(/^file:\/\//, "").trim();
    }
    return "";
}
