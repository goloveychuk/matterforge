/**
 * The host-only builder must run inside QuickJS (rquickjs embeds QuickJS-NG): bundle `device.ts` the way crates/mf-js
 * does (TypeScript stripped, imports resolved, @matter/model kept as the separate pre-bundled module), then evaluate it
 * in QuickJS-NG with only the matter-model prelude, and compare with the IR Node produces.
 */
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { after, before, describe, it } from "node:test";
import { fileURLToPath } from "node:url";
import variant from "@jitl/quickjs-ng-wasmfile-release-sync";
import { build, transform } from "esbuild";
import { newQuickJSWASMModuleFromVariant, type QuickJSContext, type QuickJSRuntime } from "quickjs-emscripten-core";
import { loadDevice } from "../src/node.ts";

const path = (relative: string) => fileURLToPath(new URL(relative, import.meta.url));
const DEVICE = path("../../../examples/living-room/device.ts");
const VALIDATE = path("../src/validate.ts");
const BUNDLE = path("../dist/matter-model.bundle.js");
const PRELUDE = path("../dist/matter-model.prelude.js");

async function bundle(entry: string): Promise<string> {
    const result = await build({
        entryPoints: [entry],
        bundle: true,
        write: false,
        format: "esm",
        platform: "neutral",
        target: "es2022",
        plugins: [
            {
                name: "matter-model-external",
                setup(b) {
                    b.onResolve({ filter: /matter-model\.bundle\.js$/ }, () => ({ path: "matter-model", external: true }));
                },
            },
        ],
    });
    return result.outputFiles[0].text;
}

describe("QuickJS-NG host evaluation", () => {
    let runtime: QuickJSRuntime;
    let vm: QuickJSContext;

    before(async () => {
        const quickjs = await newQuickJSWASMModuleFromVariant(Promise.resolve(variant));
        runtime = quickjs.newRuntime();
        runtime.setMemoryLimit(256 * 1024 * 1024);
        runtime.setMaxStackSize(4 * 1024 * 1024);
        vm = runtime.newContext();
        const modules: Record<string, string> = {
            "matter-model": readFileSync(BUNDLE, "utf8"),
            device: await bundle(DEVICE),
            "device-validate": await bundle(VALIDATE),
        };
        runtime.setModuleLoader(name => modules[name] ?? { error: new Error(`module not found: ${name}`) });
    });

    after(() => {
        vm?.dispose();
        runtime?.dispose();
    });

    it("evaluates examples/living-room/device.ts to the same IR as Node", async () => {
        const resolved = (await loadDevice(DEVICE)).ir;
        const resolvedPaths = Object.fromEntries(resolved.deviceModules.map(m => [m.specifier, m.resolvedPath]));
        vm.unwrapResult(vm.evalCode(readFileSync(PRELUDE, "utf8"), "prelude.js")).dispose();
        vm.unwrapResult(
            vm.evalCode(`globalThis.__mf_host = { resolve: s => (${JSON.stringify(resolvedPaths)})[s] ?? s };`, "host.js"),
        ).dispose();

        const started = performance.now();
        const result = vm.evalCode(
            `import ir from "device";
             globalThis.__out = JSON.stringify(ir);`,
            "main.js",
            { type: "module" },
        );
        if (result.error) {
            const error = vm.dump(result.error);
            result.error.dispose();
            assert.fail(`QuickJS threw: ${JSON.stringify(error)}`);
        }
        result.value.dispose();
        runtime.executePendingJobs();
        const out = vm.getProp(vm.global, "__out");
        const json = vm.dump(out);
        out.dispose();
        assert.equal(typeof json, "string", "device module evaluated");
        const fromQuickJs = JSON.parse(json);
        const elapsed = performance.now() - started;

        // esbuild reprints function bodies (e.g. 60000 → 6e4); everything else must be identical
        const strip = (ir: typeof resolved) => ({ ...ir, lambdas: ir.lambdas.map(({ source: _, ...rest }) => rest) });
        assert.deepEqual(strip(fromQuickJs), strip(resolved));
        const normalize = async (source: string) => (await transform(`(${source});`, { minify: true })).code;
        for (const [i, lambda] of fromQuickJs.lambdas.entries()) {
            assert.equal(await normalize(lambda.source), await normalize(resolved.lambdas[i].source), `lambda ${i + 1} source`);
        }
        assert.ok(elapsed < 30_000, `QuickJS evaluation took ${elapsed.toFixed(0)} ms`);
    });

    it("reports Matter violations from inside QuickJS", () => {
        const result = vm.evalCode(
            `import { validateMatterIR } from "device-validate";
             globalThis.__issues = JSON.stringify(validateMatterIR({ endpoints: [{ localId: 1, slug: "d", name: "d",
               deviceTypeId: 257, deviceTypeName: "DimmableLight", clusters: ["on_off", "level_control"], clusterIds: [6, 8],
               features: { level_control: ["OnOff", "Lighting"] } }] }));`,
            "validate.js",
            { type: "module" },
        );
        if (result.error) {
            const error = vm.dump(result.error);
            result.error.dispose();
            assert.fail(`QuickJS threw: ${JSON.stringify(error)}`);
        }
        result.value.dispose();
        runtime.executePendingJobs();
        const out = vm.getProp(vm.global, "__issues");
        const issues = JSON.parse(vm.dump(out));
        out.dispose();
        assert.deepEqual(issues, [
            `endpoint "d" (DimmableLight 0x0101): Mandatory feature LT of OnOff is missing — add "Lighting" to features.on_off`,
        ]);
    });
});
