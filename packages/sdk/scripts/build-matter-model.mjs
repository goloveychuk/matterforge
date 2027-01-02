// Bundles the @matter/model validator subset into dist/matter-model.bundle.js: one self-contained ESM file with no
// `node:` imports, which crates/mf-js runs in rquickjs after its prelude.js.
import { build } from "esbuild";
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const dist = join(root, "dist");
const outfile = join(dist, "matter-model.bundle.js");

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

writeFileSync(
    join(dist, "matter-model.bundle.d.ts"),
    `export { ClusterModel, ClusterVariance, DeviceTypeConformance, DeviceTypeValidationPass, Matter } from "@matter/model";\n`,
);
