/**
 * Node verification of the Emscripten toolchain in public/wasm/ (built by scripts/build-wasm-tools.sh), using the
 * same typed bridges as the browser worker (src/toolchain/*.ts):
 *
 *   node scripts/verify-wasm-tools.ts [--sdk esp32c6-wifi | esp32h2-thread-mtd | …] [--native]
 *
 * The chip (esp32c6 / esp32h2) comes from the SDK's sdk-manifest.json, never from the SDK name.
 *
 * 1. mquickjs.wasm compiles ES5 to `0xacfb` / version 1 / base_addr 0 32-bit bytecode that relocates and runs on a
 *    32-bit engine, and — when the host CLI (target/release/matterforge) is built — compiles the living-room runtime
 *    to an image of the same size that behaves like `matterforge check`'s (both are run).
 * 2. ld.wasm links dist/sdks/<sdk> (`ld @link.rsp -o firmware.elf`) with the empty and the all-12-cluster manifest,
 *    reporting link time, ELF/firmware.bin sizes and the `wrap_*` wrappers kept by --gc-sections. With --native, the
 *    same links run with the SDK's native GNU ld inside espressif/idf:v5.5.3: every loadable section must be
 *    byte-identical, esptool must produce the same firmware.bin, and src/toolchain/elf2image.ts must equal esptool.
 */

import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { existsSync, mkdirSync, readdirSync, readFileSync, statSync, writeFileSync } from "node:fs";
import { dirname, join, relative } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { gzipSync } from "node:zlib";
import { parseElf32, SHF_ALLOC } from "../src/toolchain/elf.ts";
import { elf2image, elf2imageOptionsFromArgs, type Elf2ImageOptions } from "../src/toolchain/elf2image.ts";
import type { EmscriptenFactory } from "../src/toolchain/emscripten.ts";
import { linkedWrappers, withManifest, WasmLinker, type LdModule } from "../src/toolchain/ld.ts";
import { BYTECODE_HEADER_LEN, JS_BYTECODE_MAGIC, JS_BYTECODE_VERSION_32, MqjsCompiler, type MqjsModule } from "../src/toolchain/mqjs.ts";

const web = join(dirname(fileURLToPath(import.meta.url)), "..");
const root = join(web, "../..");
const wasmDir = join(web, "public/wasm");
const scratch = join(web, ".verify");
const args = process.argv.slice(2);
const sdkName = args.includes("--sdk") ? args[args.indexOf("--sdk") + 1] : "esp32c6-wifi";
const native = args.includes("--native");

let failures = 0;
function check(ok: boolean, what: string) {
    console.log(`  ${ok ? "ok  " : "FAIL"} ${what}`);
    if (!ok) {
        failures++;
    }
}

const sha256 = (data: Uint8Array) => createHash("sha256").update(data).digest("hex");
const kib = (n: number) => `${(n / 1024).toFixed(1)} KiB`;

async function load<M>(name: string): Promise<{ factory: EmscriptenFactory<M>; wasm: WebAssembly.Module }> {
    const factory = (await import(pathToFileURL(join(wasmDir, `${name}.mjs`)).href)).default as EmscriptenFactory<M>;
    const bytes = readFileSync(join(wasmDir, `${name}.wasm`));
    console.log(`${name}.wasm: ${bytes.length} bytes raw, ${gzipSync(bytes, { level: 9 }).length} bytes gzip -9`);
    return { factory, wasm: await WebAssembly.compile(bytes) };
}

async function verifyMquickjs() {
    console.log("\n== mquickjs.wasm ==");
    const { factory, wasm } = await load<MqjsModule>("mquickjs");
    const mqjs = await MqjsCompiler.create(factory, wasm);

    const es5 =
        'var counter = 0;\nfunction tick(n) { counter += n; return "count=" + counter; }\n' +
        "globalThis.__mf_dispatch = function (id, arg) { return tick(id + (arg | 0)); };\n";
    const t0 = performance.now();
    const bc = mqjs.compile(es5, "test.js");
    const ms = performance.now() - t0;
    console.log(`  ES5 test script (${es5.length} B) -> ${bc.bytes.length} B bytecode in ${ms.toFixed(1)} ms`);
    check(bc.magic === JS_BYTECODE_MAGIC, `magic 0x${bc.magic.toString(16)} == 0xacfb`);
    check(bc.version === JS_BYTECODE_VERSION_32, `version ${bc.version} == JS_BYTECODE_VERSION_32 (32-bit, bit 15 clear)`);
    check(bc.baseAddr === 0, `base_addr ${bc.baseAddr} == 0 (canonical relocatable image)`);
    check(bc.bytes.length > BYTECODE_HEADER_LEN, "heap image follows the 16-byte JSBytecodeHeader32");
    const ran = mqjs.run(bc.bytes, "__mf_dispatch(2, 3) + ';' + tick(10)");
    check(ran === "count=5;count=15", `relocates + runs on 32-bit MicroQuickJS like mf_vm.c: ${JSON.stringify(ran)}`);

    let message = "";
    try {
        mqjs.compile("var = ;", "bad.js");
    } catch (err) {
        message = String(err);
    }
    check(/variable name expected[\s\S]*bad\.js:1:5/.test(message), `syntax errors surface with location: ${JSON.stringify(message.split("\n")[0])}`);

    // Byte-identity with the host CLI's JS_PrepareBytecode64to32 path
    const cli = join(root, "target/release/matterforge");
    if (!existsSync(cli)) {
        console.log("  (skip) target/release/matterforge not built: no byte-identity check against the host CLI");
        return;
    }
    const out = join(scratch, "living-room");
    execFileSync(cli, ["check", join(root, "examples/living-room/device.ts"), "--out", out], { stdio: "pipe" });
    const runtime = readFileSync(join(out, "runtime.es5.js"), "utf8");
    const reference = readFileSync(join(out, "runtime.mqjs32.bin"));
    const t1 = performance.now();
    const living = mqjs.compile(runtime);
    const ms2 = performance.now() - t1;
    console.log(`  living-room runtime.es5.js (${runtime.length} B) -> ${living.bytes.length} B in ${ms2.toFixed(1)} ms`);
    // The host compiles on a 64-bit heap and converts (JS_PrepareBytecode64to32): same objects and size, but string
    // padding keeps leftover 64-bit heap bytes and the compaction order can differ, so compare structure + behaviour.
    const same = living.bytes.length === reference.length;
    const differing = living.bytes.reduce((n, b, i) => n + (b !== reference[i] ? 1 : 0), 0);
    check(same, `same size as \`matterforge check\` runtime.mqjs32.bin (${reference.length} B; ${differing} bytes differ: 64-bit heap padding/order)`);
    check(Buffer.compare(Buffer.from(living.bytes.subarray(0, 4)), reference.subarray(0, 4)) === 0, "same JSBytecodeHeader32 magic/version");
    const probe = "typeof globalThis.__mf_init + ',' + typeof globalThis.__mf_dispatch";
    const ours = mqjs.run(living.bytes, probe);
    const theirs = mqjs.run(new Uint8Array(reference), probe);
    check(ours === "function,function" && theirs === ours, `both images load + run on the 32-bit engine: ours ${ours}, CLI ${theirs}`);
}

function readTree(dir: string, skip: (rel: string) => boolean): Map<string, Uint8Array> {
    const files = new Map<string, Uint8Array>();
    const walk = (d: string) => {
        for (const name of readdirSync(d)) {
            const path = join(d, name);
            const rel = relative(dir, path);
            if (skip(rel)) {
                continue;
            }
            if (statSync(path).isDirectory()) {
                walk(path);
            } else {
                files.set(rel, new Uint8Array(readFileSync(path)));
            }
        }
    };
    walk(dir);
    return files;
}

async function verifyLd() {
    console.log("\n== ld.wasm ==");
    const { factory, wasm } = await load<LdModule>("ld");
    const sdkDir = join(root, "dist/sdks", sdkName);
    if (!existsSync(join(sdkDir, "link.rsp"))) {
        console.log(`  (skip) ${sdkDir} missing: run scripts/package-sdk.sh ${sdkName}`);
        failures++;
        return;
    }
    const files = readTree(sdkDir, rel => rel === "bin" || rel === "reference" || rel.endsWith(".map"));
    const total = [...files.values()].reduce((n, d) => n + d.length, 0);
    console.log(`  SDK ${sdkName}: ${files.size} files, ${(total / 1048576).toFixed(1)} MiB in MEMFS`);

    const linker = new WasmLinker(factory, wasm);
    const enc = new TextEncoder();
    const rsp = new TextDecoder().decode(files.get("link.rsp"));
    const variants = [
        { name: "core (empty manifest)", tag: "core", overlay: new Map<string, Uint8Array>() },
        {
            name: "all 12 clusters (tests/device_manifest_all12.o)",
            tag: "all12",
            overlay: new Map([["link.rsp", enc.encode(withManifest(rsp, "tests/device_manifest_all12.o"))]]),
        },
    ];
    mkdirSync(scratch, { recursive: true });
    const elfs = new Map<string, Uint8Array>();
    for (const v of variants) {
        const res = await linker.link({ files, overlay: v.overlay });
        const elf = res.outputs.get("/out/firmware.elf");
        const map = res.outputs.get("/out/firmware.map");
        if (res.exitCode !== 0 || !elf || !map) {
            check(false, `${v.name}: ld exited ${res.exitCode}\n${res.log.slice(-20).join("\n")}`);
            continue;
        }
        const wrappers = linkedWrappers(new TextDecoder().decode(map));
        console.log(
            `  ${v.name}: link ${res.linkMs.toFixed(0)} ms (+${res.setupMs.toFixed(0)} ms instantiate/MEMFS), ` +
                `firmware.elf ${elf.length} B (${kib(elf.length)}), ${wrappers.length} wrap_* kept`,
        );
        writeFileSync(join(scratch, `wasm-${v.tag}.elf`), elf);
        elfs.set(v.tag, elf);
        check(elf[0] === 0x7f && elf[1] === 0x45 && elf[4] === 1 && elf[18] === 243, `${v.tag}: ELF32 EM_RISCV executable`);
        check(wrappers.length === (v.tag === "core" ? 0 : 12), `${v.tag}: ${wrappers.length} cluster wrappers linked (${wrappers.join(", ") || "none"})`);
    }

    const manifest = JSON.parse(new TextDecoder().decode(files.get("sdk-manifest.json"))) as {
        chip: Elf2ImageOptions["chip"];
        ota_slot_bytes: number;
        elf2image: { args: string[] };
    };
    for (const [tag, elf] of elfs) {
        const t0 = performance.now();
        const bin = await elf2image(elf, elf2imageOptionsFromArgs(manifest.chip, manifest.elf2image.args));
        console.log(
            `  ${tag}: firmware.bin ${bin.length} B (${kib(bin.length)}) via TS elf2image in ${(performance.now() - t0).toFixed(0)} ms, ` +
                `headroom ${manifest.ota_slot_bytes - bin.length} B (${kib(manifest.ota_slot_bytes - bin.length)}) in the 1,920 KiB ota_0 slot`,
        );
    }

    if (!native) {
        console.log("  (pass --native to compare with the SDK's native GNU ld + esptool in espressif/idf:v5.5.3)");
        return;
    }
    console.log("  native GNU ld + esptool elf2image (espressif/idf:v5.5.3, linux) on the same SDK:");
    const e2i = manifest.elf2image.args.join(" ");
    const script =
        "set -e; cd /sdk; esptool() { /opt/esp/python_env/idf5.5_py3.12_env/bin/python -m esptool \"$@\" >/dev/null; }; " +
        "t0=$(date +%s%N); ./bin/riscv32-esp-elf-ld @link.rsp -o /work/native-core.elf; t1=$(date +%s%N); " +
        'sed "s#^manifest/device_manifest.o\\$#tests/device_manifest_all12.o#" link.rsp > /work/link12.rsp; ' +
        "./bin/riscv32-esp-elf-ld @/work/link12.rsp -o /work/native-all12.elf; " +
        'echo "    native ld core link: $(( (t1 - t0) / 1000000 )) ms"; ' +
        `for t in core all12; do for k in native wasm; do esptool --chip ${manifest.chip} elf2image ${e2i} -o /work/esptool-$k-$t.bin /work/$k-$t.elf; done; done`;
    execFileSync(
        "docker",
        ["run", "--rm", "--network", "none", "--entrypoint", "/bin/bash", "-v", `${sdkDir}:/sdk:ro`, "-v", `${scratch}:/work`, "espressif/idf:v5.5.3", "-c", script],
        { stdio: "inherit" },
    );
    for (const [tag, elf] of elfs) {
        const ref = new Uint8Array(readFileSync(join(scratch, `native-${tag}.elf`)));
        const ours = parseElf32(elf);
        const theirs = parseElf32(ref);
        // Loadable content must match exactly. The .symtab/.strtab order follows ld's symbol hash traversal,
        // which differs between a wasm32 and a 64-bit host, so symbols are compared as sets.
        const alloc = (e: ReturnType<typeof parseElf32>) => e.sections.filter(s => s.flags & SHF_ALLOC);
        const sameAlloc =
            alloc(ours).length === alloc(theirs).length &&
            alloc(ours).every((s, i) => {
                const t = alloc(theirs)[i];
                return s.name === t.name && s.addr === t.addr && s.size === t.size && Buffer.compare(Buffer.from(s.data), Buffer.from(t.data)) === 0;
            });
        check(sameAlloc, `${tag}: all ${alloc(ours).length} SHF_ALLOC sections byte-identical to native ld (entry 0x${ours.entry.toString(16)})`);
        const symKey = (e: ReturnType<typeof parseElf32>) =>
            e.symbols().map(s => `${s.name}|${s.value}|${s.size}|${s.info}|${s.shndx}`).sort().join("\n");
        check(symKey(ours) === symKey(theirs), `${tag}: identical symbol table contents (${ours.symbols().length} symbols, order aside)`);

        const esptoolWasm = new Uint8Array(readFileSync(join(scratch, `esptool-wasm-${tag}.bin`)));
        const esptoolNative = new Uint8Array(readFileSync(join(scratch, `esptool-native-${tag}.bin`)));
        // app_elf_sha256 (0xb0, 32 B) hashes the ELF file itself; checksum + digest follow from it
        const differing = [...esptoolWasm].filter((b, i) => b !== esptoolNative[i] && !(i >= 0xb0 && i < 0xd0) && i < esptoolWasm.length - 33).length;
        check(esptoolWasm.length === esptoolNative.length && differing === 0, `${tag}: esptool firmware.bin identical to the native-ld build except app_elf_sha256 (${esptoolWasm.length} B)`);

        const tsImage = await elf2image(elf, elf2imageOptionsFromArgs(manifest.chip, manifest.elf2image.args));
        check(Buffer.compare(Buffer.from(tsImage), Buffer.from(esptoolWasm)) === 0, `${tag}: TS elf2image == esptool elf2image byte-for-byte (sha256 ${sha256(tsImage).slice(0, 16)})`);
    }
}

await verifyMquickjs();
await verifyLd();
console.log(failures ? `\n${failures} check(s) FAILED` : "\nall checks passed");
process.exitCode = failures ? 1 : 0;
