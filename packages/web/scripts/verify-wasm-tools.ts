/**
 * Both modes have to make the same firmware: links an SDK in dist/sdks with all clusters, with ld.wasm and with the native ld
 * of server builds (scripts/build-ld.sh), and compares the results. Run it after building either of the two.
 *
 *   node scripts/verify-wasm-tools.ts [esp32c6-thread]
 */

import { execFileSync } from "node:child_process";
import { readdirSync, readFileSync, rmSync, statSync } from "node:fs";
import { join } from "node:path";
import { WasmLinker } from "../src/build/ld.ts";

const root = join(import.meta.dirname, "../../..");
const name = process.argv[2] ?? "esp32c6-thread";
const sdk = join(root, "dist/sdks", name);
const files = new Map<string, Uint8Array>();
for (const path of readdirSync(sdk, { recursive: true, encoding: "utf8" })) {
    if (!path.startsWith("bin/") && statSync(join(sdk, path)).isFile()) {
        files.set(path, readFileSync(join(sdk, path)));
    }
}
files.set("manifest/device_manifest.o", files.get("tests/device_manifest_all12.o")!);

// Without symbols: their order depends on the hash tables of ld, which differ between 32 and 64 bits
const args = ["-s"];
const wasm = join(root, "packages/web/public/wasm");
const { default: factory } = await import(join(wasm, "ld.mjs"));
const linked = await new WasmLinker(factory, await WebAssembly.compile(readFileSync(join(wasm, "ld.wasm")))).link(files, args);
if (!linked.elf) {
    throw new Error(`ld.wasm ended with ${linked.exitCode}:\n${linked.log.join("\n")}`);
}

const rsp = readFileSync(join(sdk, "link.rsp"), "utf8").replace("manifest/device_manifest.o", "tests/device_manifest_all12.o").trim().split("\n");
const out = join(root, "dist/ld/verify.elf");
const host = `${process.arch === "arm64" ? "aarch64" : "x86_64"}-${process.platform === "darwin" ? "macos" : "linux"}`;
try {
    execFileSync(join(root, "dist/ld", `ld-${host}`), [...rsp, "-o", out, ...args], { cwd: sdk, stdio: "inherit" });
    if (!readFileSync(out).equals(linked.elf)) {
        throw new Error(`${name}: ld.wasm and the native ld make different firmware`);
    }
} finally {
    rmSync(out, { force: true });
}
console.log(`${name}: ld.wasm and the native ld make the same ${linked.elf.length} bytes`);
