/**
 * `npm run sdks [target ...]`: packs every SDK present in dist/sdks/ (from scripts/package-sdk.sh) for the browser
 * with scripts/package-web-sdk.sh → public/sdks/<target>.tar.gz + <target>.json + index.json, which the build
 * worker downloads and caches in OPFS.
 */

import { execFileSync } from "node:child_process";
import { existsSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { TARGETS as ALL_TARGETS } from "../src/targets.ts";

const root = join(dirname(fileURLToPath(import.meta.url)), "../../..");
const TARGETS = ALL_TARGETS.map(t => t.id);
const requested = process.argv.slice(2);

let packed = 0;
for (const target of requested.length ? requested : TARGETS) {
    if (!existsSync(join(root, "dist/sdks", target, "link.rsp"))) {
        console.log(`skip ${target}: dist/sdks/${target} not packaged (scripts/package-sdk.sh ${target})`);
        continue;
    }
    execFileSync(join(root, "scripts/package-web-sdk.sh"), [target], { stdio: "inherit" });
    packed++;
}
if (!packed) {
    console.log("no SDK packed: build one with scripts/package-sdk.sh <target> first");
}
