// Bundles the @matter/model validator subset into dist/matter-model.bundle.js: one self-contained ESM file with no
// `node:` imports that rquickjs loads after dist/matter-model.prelude.js.
import { build } from "esbuild";
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { gzipSync } from "node:zlib";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const dist = join(root, "dist");
const outfile = join(dist, "matter-model.bundle.js");

// Globals @matter/general touches at module-evaluation time that QuickJS does not provide.
const PRELUDE = [
    "globalThis.console ??= { log() {}, info() {}, warn() {}, error() {}, debug() {}, trace() {} };",
    "globalThis.performance ??= { now: () => Date.now(), timeOrigin: Date.now() };",
    "globalThis.URL ??= class URL { constructor(href) { this.href = String(href); } toString() { return this.href; } };",
    "globalThis.queueMicrotask ??= fn => { Promise.resolve().then(fn); };",
].join("\n");

mkdirSync(dist, { recursive: true });

const result = await build({
    entryPoints: [join(root, "src/matter-model-entry.ts")],
    outfile,
    bundle: true,
    minify: true,
    platform: "neutral",
    format: "esm",
    target: "es2022",
    mainFields: ["module", "main"],
    conditions: ["import"],
    legalComments: "external",
    metafile: true,
    logLevel: "warning",
});

const code = readFileSync(outfile, "utf8");
const nodeImports = code.match(/["']node:[a-z_/]+["']/g);
if (nodeImports) {
    throw new Error(`matter-model.bundle.js must not reference node: modules, found ${[...new Set(nodeImports)].join(", ")}`);
}
const external = Object.values(result.metafile.outputs).flatMap(output => output.imports.map(i => i.path));
if (external.length) {
    throw new Error(`matter-model.bundle.js must be self-contained, found imports of ${external.join(", ")}`);
}

writeFileSync(join(dist, "matter-model.prelude.js"), PRELUDE + "\n");
writeFileSync(
    join(dist, "matter-model.bundle.d.ts"),
    `export { ClusterModel, ClusterVariance, DeviceTypeConformance, DeviceTypeValidationPass, Matter } from "@matter/model";\n`,
);

const inputs = Object.keys(result.metafile.inputs).length;
const kb = n => `${(n / 1024).toFixed(1)} KiB`;
const raw = Buffer.byteLength(code);
const gz = gzipSync(code, { level: 9 }).length;
console.log(`matter-model.bundle.js: ${raw} bytes (${kb(raw)}), gzip -9 ${gz} bytes (${kb(gz)}), ${inputs} input modules`);
