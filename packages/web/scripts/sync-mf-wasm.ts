/**
 * Brings crates/mf-wasm into the web app (src/wasm/mf_wasm.js + mf_wasm_bg.wasm, git-ignored):
 *
 *   node scripts/sync-mf-wasm.ts [--build]
 *
 * Copies an existing crates/mf-wasm/pkg (wasm-pack output); with --build, or when pkg/ is missing and wasm-pack is
 * installed, runs `wasm-pack build crates/mf-wasm --target web --release` first. Without either it prints the
 * steps and exits 0, so `npm run build` keeps working standalone (src/wasm/mf-wasm.ts degrades gracefully).
 */

import { execFileSync } from "node:child_process";
import { copyFileSync, existsSync, readdirSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const web = join(dirname(fileURLToPath(import.meta.url)), "..");
const crate = join(web, "../../crates/mf-wasm");
const pkg = join(crate, "pkg");
const dest = join(web, "src/wasm");

function hasWasmPack(): boolean {
    try {
        execFileSync("wasm-pack", ["--version"], { stdio: "ignore" });
        return true;
    } catch {
        return false;
    }
}

const wantBuild = process.argv.includes("--build") || !existsSync(join(pkg, "mf_wasm.js"));
if (wantBuild) {
    if (!existsSync(join(crate, "Cargo.toml"))) {
        console.log("crates/mf-wasm does not exist yet: packages/web runs without it (see src/wasm/mf-wasm.ts).");
        process.exit(0);
    }
    if (!hasWasmPack()) {
        console.log(
            [
                "crates/mf-wasm/pkg is missing and wasm-pack is not installed. Either:",
                "  cargo install wasm-pack && npm run wasm:mf -- --build",
                "or build it anywhere and rerun:",
                "  wasm-pack build crates/mf-wasm --target web --release   # → crates/mf-wasm/pkg/",
                "  npm run wasm:mf",
            ].join("\n"),
        );
        process.exit(0);
    }
    execFileSync("wasm-pack", ["build", crate, "--target", "web", "--release", "--out-dir", pkg, "--out-name", "mf_wasm"], { stdio: "inherit" });
}

let copied = 0;
for (const name of readdirSync(pkg)) {
    if (/^mf_wasm(_bg)?\.(js|wasm|d\.ts|wasm\.d\.ts)$/.test(name)) {
        copyFileSync(join(pkg, name), join(dest, name));
        console.log(`src/wasm/${name}`);
        copied++;
    }
}
if (!copied) {
    console.error(`no mf_wasm.* files in ${pkg}`);
    process.exit(1);
}
console.log("mf-wasm synced: rebuild / reload the IDE to use the full pipeline.");
