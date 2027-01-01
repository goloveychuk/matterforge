/**
 * Builds the web IDE with Node alone, without `npm install`: types are stripped, JSX is compiled by the copy of sucrase that
 * the page has too, imports point at the files they mean, and libraries are copies of their esm.sh builds, pinned with their
 * SHA-256 in vendor.lock.json.
 *
 *   node build.ts                 dist/, for any static host and for `matterforge serve`
 *   node build.ts --out <dir>     the same, elsewhere
 *   node build.ts --server --out <dir>   only for server mode: without the tools and SDKs, which the server has
 *   node build.ts --packages <dir>       what device.ts imports, for a server without this repository
 *   node build.ts --serve [port]  development: sources are read again on every reload, /api goes to `matterforge serve`
 *   node build.ts --lock          after changing LIBRARIES: resolves them again and writes vendor.lock.json
 *
 * The SDK archives in public/sdks/ are pinned: the page has their SHA-256 and takes no others.
 *
 * Modules keep their paths in the repository, below app-<hash>/, so their URLs change with their content.
 */

import { createHash } from "node:crypto";
import { cpSync, existsSync, mkdirSync, readFileSync, rmSync, statSync, writeFileSync } from "node:fs";
import { createServer, request as httpRequest, type IncomingMessage, type ServerResponse } from "node:http";
import { stripTypeScriptTypes } from "node:module";
import { dirname, extname, join, normalize, posix, relative, resolve, sep } from "node:path";
import { fileURLToPath } from "node:url";

const WEB = dirname(fileURLToPath(import.meta.url));
const REPO = resolve(WEB, "../..");
const LOCK = join(WEB, "vendor.lock.json");
const CACHE = join(WEB, ".vendor");
const CDN = "https://esm.sh";

/** What the sources import by name. Their own dependencies are in the lock file. */
const LIBRARIES: Readonly<Record<string, string>> = {
    "@codemirror/autocomplete": "/@codemirror/autocomplete@6.20.4",
    "@codemirror/commands": "/@codemirror/commands@6.11.2",
    "@codemirror/lang-javascript": "/@codemirror/lang-javascript@6.2.5",
    "@codemirror/language": "/@codemirror/language@6.13.1",
    "@codemirror/lint": "/@codemirror/lint@6.9.8",
    "@codemirror/search": "/@codemirror/search@6.7.3",
    "@codemirror/state": "/@codemirror/state@6.7.6",
    "@codemirror/theme-one-dark": "/@codemirror/theme-one-dark@6.1.3",
    "@codemirror/view": "/@codemirror/view@6.44.2",
    "@matter/model": "/@matter/model@0.18.1?bundle",
    "esptool-js": "/esptool-js@0.7.1",
    qrcode: "/qrcode@1.5.4",
    react: "/react@19.3.1",
    "react/jsx-runtime": "/react@19.3.1/es2022/jsx-runtime.mjs",
    "react-dom": "/react-dom@19.3.1",
    "react-dom/client": "/react-dom@19.3.1/es2022/client.mjs",
    sucrase: "/sucrase@3.35.1?bundle",
    // The published file: the esm.sh build adds a Buffer polyfill that it does not need here
    "es-module-lexer": "/es-module-lexer@3.0.5/dist/lexer.js?raw",
};

const ENTRIES = ["packages/web/src/main.tsx", "packages/web/src/dsl/dsl.worker.ts"];
/** Of web only mode. */
const BUILD_WORKER = "packages/web/src/build/build.worker.ts";
const STYLES = "packages/web/src/styles.css";
/** Generated, and missing in a fresh checkout: the IDE then says how to make it. */
const MF_WASM = ["crates/mf-wasm/pkg/mf_wasm.js", "crates/mf-wasm/pkg/mf_wasm_bg.wasm"];

interface Lock {
    /** Name in the sources → path of the module on the CDN. */
    libraries: Record<string, string>;
    modules: Record<string, { sha256: string; imports: Record<string, string> }>;
}

const sha256 = (data: string | Uint8Array) => createHash("sha256").update(data).digest("hex");
const posixPath = (path: string) => path.split(sep).join("/");

/* ---------------------------------------------------------------------------------------------------------------- */
/* libraries                                                                                                         */

/** Imports of a minified esm.sh build: absolute, or of a module next to it, which tells them from similar text in strings. */
const CDN_IMPORT = /\b(from|import)(\s*\(?\s*)"(\/[^"\n]+|\.\/[\w.-]+\.mjs)"/g;
const EXACT = /^\/(?:@[^/@]+\/)?[^/@]+@\d[^/^~]*\/.+/;
/** @lezer/lr only looks for a debug flag there, behind `typeof process`. */
const NO_PROCESS = "/node/process.mjs";

async function fetchText(path: string): Promise<string> {
    const res = await fetch(CDN + path);
    if (!res.ok) {
        throw new Error(`${CDN}${path}: HTTP ${res.status}`);
    }
    return res.text();
}

const packageOf = (path: string) => /^\/((?:@[^/@]+\/)?[^/@]+)/.exec(path)?.[1] ?? path;

/** `/pako@^2.1.0?target=es2022` is a stub that points at the module of one exact version. */
async function resolveModule(path: string): Promise<string> {
    if (EXACT.test(path) || path === NO_PROCESS) {
        return path;
    }
    const url = new URL(path, CDN);
    url.searchParams.set("target", "es2022");
    const stub = await fetchText(url.pathname + url.search);
    const target = /export \* from "(\/[^"]+\.mjs)"/.exec(stub)?.[1];
    if (!target || !EXACT.test(target)) {
        throw new Error(`${url.href} does not point at a module:\n${stub.slice(0, 400)}`);
    }
    return target;
}

async function lock(): Promise<void> {
    const out: Lock = { libraries: {}, modules: {} };
    const queue: string[] = [];
    for (const [name, path] of Object.entries(LIBRARIES)) {
        queue.push((out.libraries[name] = await resolveModule(path)));
    }
    for (let path = queue.shift(); path; path = queue.shift()) {
        if (out.modules[path]) {
            continue;
        }
        const code = await fetchText(path);
        const imports: Record<string, string> = {};
        for (const [, , , written] of code.matchAll(CDN_IMPORT)) {
            const specifier = written.startsWith(".") ? posix.join(posix.dirname(path), written) : written;
            // Our version of a library is the only one: with two copies of CodeMirror's state, the editor does not work
            const module = out.libraries[packageOf(specifier)] ?? (await resolveModule(specifier));
            imports[written] = EXACT.test(specifier) ? specifier : module;
            if (module !== NO_PROCESS) {
                queue.push(imports[written]);
            }
        }
        out.modules[path] = { sha256: sha256(code), imports };
    }
    const versions = Map.groupBy(Object.keys(out.modules), packageOf);
    for (const [name, modules] of versions) {
        if (new Set(modules.map(module => module.slice(name.length + 2).split("/")[0])).size > 1) {
            throw new Error(`more than one version of ${name}: ${modules.join(", ")}. Add it to LIBRARIES`);
        }
    }
    out.modules = Object.fromEntries(Object.entries(out.modules).sort(([a], [b]) => (a < b ? -1 : 1)));
    writeFileSync(LOCK, JSON.stringify(out, null, 2) + "\n");
    console.log(`locked ${Object.keys(out.modules).length} modules of ${Object.keys(out.libraries).length} libraries`);
}

let lockFile: Lock | undefined;
const locked = () => (lockFile ??= JSON.parse(readFileSync(LOCK, "utf8")) as Lock);

/** File below vendor/ for a module of the CDN. */
function vendorFile(path: string): string {
    if (path === NO_PROCESS) {
        return "no-process.js";
    }
    return path.slice(1).replace(/\?.*$/, "").replace(/\.json$/, ".json.js").replace(/\.mjs$/, ".js");
}

/** A module as the CDN has it. */
async function vendorSource(path: string): Promise<string> {
    const entry = locked().modules[path];
    const cached = join(CACHE, entry.sha256);
    let code = existsSync(cached) ? readFileSync(cached, "utf8") : undefined;
    if (code === undefined || sha256(code) !== entry.sha256) {
        code = await fetchText(path);
        const got = sha256(code);
        if (got !== entry.sha256) {
            throw new Error(`${CDN}${path} is not what vendor.lock.json has (sha256 ${got}). If that is expected, run: node build.ts --lock`);
        }
        mkdirSync(CACHE, { recursive: true });
        writeFileSync(cached, code);
    }
    return code;
}

async function vendorModule(path: string): Promise<string> {
    if (path === NO_PROCESS) {
        return "export default undefined;\n";
    }
    const { imports } = locked().modules[path];
    const code = await vendorSource(path);
    const from = posix.dirname(vendorFile(path));
    return code
        .replace(CDN_IMPORT, (_, keyword: string, gap: string, specifier: string) => {
            const to = posix.relative(from, vendorFile(imports[specifier]));
            return `${keyword}${gap}"${to.startsWith(".") ? to : `./${to}`}"`;
        })
        .replace(/\n?\/\/# sourceMappingURL=.*\s*$/, "\n");
}

/* ---------------------------------------------------------------------------------------------------------------- */
/* sources                                                                                                           */

/** Import and re-export statements of our own sources: after the types are gone, and only at the start of a line. */
const STATIC_IMPORT = /^((?:import|export)\b[^"'`;]*?\bfrom\s*|import\s*)"([^"\n]+)"/gm;
const DYNAMIC_IMPORT = /\bimport\("([^"\n]+)"\)/g;
const WORKER_URL = /new URL\("(\.[^"\n]+)\.ts", import\.meta\.url\)/g;

/** Where an import of a source leads: a path in the repository, or `vendor/…`. */
function target(specifier: string, from: string): string {
    if (specifier.startsWith(".")) {
        const path = posix.join(posix.dirname(from), specifier);
        // packages/sdk bundles this for the Rust host with esbuild
        return path === "packages/sdk/dist/matter-model.bundle.js" ? target("@matter/model", from) : path;
    }
    const own = /^@matterforge\/(?:(sdk)|driver-([\w-]+))$/.exec(specifier);
    if (own) {
        return own[1] ? "packages/sdk/src/index.ts" : `packages/drivers/${own[2]}/index.ts`;
    }
    const library = locked().libraries[specifier];
    if (!library) {
        throw new Error(`${from} imports "${specifier}", which is not in LIBRARIES of packages/web/build.ts`);
    }
    return `vendor/${vendorFile(library)}`;
}

/** `x.ts` and `x.tsx` → `x.js`, `x.ts?raw` → `x.ts.raw.js`, `x.json?pins` → `x.json.pins.js`. */
const outputName = (path: string) => path.replace(/\?(raw|pins)$/, ".$1.js").replace(/\.tsx?$/, ".js");

let sucrase: Promise<typeof import("sucrase")> | undefined;

/** Node strips types, but leaves JSX. */
async function compileJsx(source: string, filePath: string): Promise<string> {
    sucrase ??= vendorSource(locked().libraries.sucrase).then(code => import(`data:text/javascript;base64,${Buffer.from(code).toString("base64")}`));
    const { code } = (await sucrase).transform(source, {
        transforms: ["typescript", "jsx"],
        jsxRuntime: "automatic",
        production: true,
        disableESTransforms: true,
        keepUnusedImports: true,
        filePath,
    });
    // Its own import goes in front of the first line, which can be an import too
    return code.replace(/^import \{[^}]*\} from "react\/jsx-runtime";/, "$&\n");
}

async function compile(path: string): Promise<{ code: string; imports: string[] }> {
    const imports: string[] = [];
    const link = (specifier: string) => {
        const to = target(specifier, path);
        imports.push(to);
        const url = posix.relative(posix.dirname(path), outputName(to));
        return url.startsWith(".") ? url : `./${url}`;
    };
    const source = readFileSync(join(REPO, path), "utf8");
    const code = (path.endsWith(".tsx") ? await compileJsx(source, path) : stripTypeScriptTypes(source, { mode: "strip" }))
        .replace(STATIC_IMPORT, (_, head: string, specifier: string) => `${head}"${link(specifier)}"`)
        .replace(DYNAMIC_IMPORT, (_, specifier: string) => `import("${link(specifier)}")`)
        .replace(WORKER_URL, (_, file: string) => `new URL("${file}.js", import.meta.url)`);
    return { code, imports };
}

const rawModule = (path: string) => `export default ${JSON.stringify(readFileSync(join(REPO, path), "utf8"))};\n`;

/** What the page needs to know of each SDK (src/raw.d.ts) in the index of scripts/package-web-sdk.sh. */
function pinsModule(path: string): string {
    const file = join(REPO, path);
    const index = existsSync(file) ? (JSON.parse(readFileSync(file, "utf8")) as { sdks: Record<string, unknown>[] }) : { sdks: [] };
    const pins = index.sdks.map(sdk => ({
        target: sdk.sdk,
        file: sdk.archive,
        bytes: sdk.tar_gz_bytes,
        sha256: sdk.tar_gz_sha256,
        archiveRoot: sdk.archive_root,
    }));
    for (const { file: archive, sha256: pinned } of pins) {
        if (sha256(readFileSync(join(dirname(file), String(archive)))) !== pinned) {
            throw new Error(`${archive} is not the one in ${path}: run scripts/package-web-sdk.sh again`);
        }
    }
    return `export default ${JSON.stringify(pins)};\n`;
}

function indexHtml(app: string): string {
    return readFileSync(join(WEB, "index.html"), "utf8").replaceAll("%APP%", app);
}

/** One file of the app, by its path below app-<hash>/. */
async function appFile(name: string): Promise<string | Uint8Array | undefined> {
    if (name.startsWith("vendor/")) {
        const path = [NO_PROCESS, ...Object.keys(locked().modules)].find(module => `vendor/${vendorFile(module)}` === name);
        return path && vendorModule(path);
    }
    if (name.endsWith(".raw.js")) {
        return rawModule(name.slice(0, -".raw.js".length));
    }
    if (name.endsWith(".pins.js")) {
        return pinsModule(name.slice(0, -".pins.js".length));
    }
    if (MF_WASM.includes(name) || name === STYLES) {
        return existsSync(join(REPO, name)) ? readFileSync(join(REPO, name)) : undefined;
    }
    const source = [".ts", ".tsx"].map(ext => name.replace(/\.js$/, ext)).find(path => existsSync(join(REPO, path)));
    return source && /^packages\/(web|sdk|drivers)\//.test(name) ? (await compile(source)).code : undefined;
}

async function build(out: string, serverOnly: boolean): Promise<void> {
    const files = new Map<string, string | Uint8Array>();
    const queue = serverOnly ? [...ENTRIES] : [...ENTRIES, BUILD_WORKER];
    for (let path = queue.shift(); path; path = queue.shift()) {
        const name = outputName(path);
        if (files.has(name)) {
            continue;
        }
        if (path.startsWith("vendor/") || /\?(raw|pins)$/.test(path)) {
            files.set(name, (await appFile(name))!);
        } else if (MF_WASM.includes(path)) {
            continue;
        } else {
            const { code, imports } = await compile(path);
            files.set(name, code);
            queue.push(...imports);
        }
        if (path.startsWith("vendor/")) {
            const module = Object.keys(locked().modules).find(m => `vendor/${vendorFile(m)}` === path);
            queue.push(...Object.values(module ? locked().modules[module].imports : {}).map(m => `vendor/${vendorFile(m)}`));
        }
    }
    files.set(STYLES, readFileSync(join(REPO, STYLES)));
    for (const name of serverOnly ? [] : MF_WASM) {
        const data = await appFile(name);
        if (data) {
            files.set(name, data);
        } else {
            console.warn(`${name} is missing: run crates/mf-wasm/build-pkg.sh`);
        }
    }

    const hash = createHash("sha256");
    for (const [name, data] of [...files].sort(([a], [b]) => (a < b ? -1 : 1))) {
        hash.update(`${name}\0${sha256(data)}\n`);
    }
    const app = `app-${hash.digest("hex").slice(0, 12)}`;
    rmSync(out, { recursive: true, force: true });
    for (const [name, data] of files) {
        const file = join(out, app, name);
        mkdirSync(dirname(file), { recursive: true });
        writeFileSync(file, data);
    }
    if (!serverOnly) {
        cpSync(join(WEB, "public"), out, { recursive: true, filter: file => !file.endsWith(".gitignore") });
    }
    writeFileSync(join(out, "index.html"), indexHtml(app));
    const bytes = [...files.values()].reduce((sum, data) => sum + Buffer.byteLength(data), 0);
    console.log(`${relative(process.cwd(), out) || out}: ${files.size} modules, ${(bytes / 1e6).toFixed(1)} MB, ${app}`);
}

/** The sdk and drivers packages, with the copy of @matter/model that the web IDE has too. */
async function copyPackages(out: string): Promise<void> {
    rmSync(out, { recursive: true, force: true });
    const wanted = (file: string) => !/(^|\/)(node_modules|test|scripts|dist)$|tsconfig[^/]*$/.test(posixPath(file));
    for (const name of ["sdk", "drivers"]) {
        cpSync(join(REPO, "packages", name), join(out, name), { recursive: true, filter: wanted });
    }
    mkdirSync(join(out, "sdk/dist"));
    writeFileSync(join(out, "sdk/dist/matter-model.bundle.js"), await vendorModule(locked().libraries["@matter/model"]));
}

/* ---------------------------------------------------------------------------------------------------------------- */
/* development server                                                                                                */

const TYPES: Record<string, string> = {
    ".html": "text/html; charset=utf-8",
    ".js": "text/javascript",
    ".mjs": "text/javascript",
    ".css": "text/css",
    ".json": "application/json",
    ".wasm": "application/wasm",
};

/** `matterforge serve`. It compares Origin with Host, so Host stays that of this page. */
function proxyApi(req: IncomingMessage, res: ServerResponse) {
    const upstream = httpRequest({ host: "127.0.0.1", port: 4180, path: req.url, method: req.method, headers: req.headers }, answer => {
        res.writeHead(answer.statusCode ?? 502, answer.headers);
        answer.pipe(res);
    });
    upstream.on("error", () => res.writeHead(502).end());
    req.pipe(upstream);
}

function serve(port: number) {
    const server = createServer(async (req, res) => {
        const path = decodeURIComponent(new URL(req.url ?? "/", "http://localhost").pathname);
        if (path.startsWith("/api/")) {
            return proxyApi(req, res);
        }
        try {
            const name = posixPath(normalize(path)).slice(1);
            let data: string | Uint8Array | undefined;
            if (name === "") {
                data = indexHtml("app");
            } else if (name.startsWith("app/")) {
                data = await appFile(name.slice("app/".length));
            } else if (!name.startsWith("..") && statSync(join(WEB, "public", name), { throwIfNoEntry: false })?.isFile()) {
                data = readFileSync(join(WEB, "public", name));
            }
            if (data === undefined) {
                res.writeHead(404).end("not found");
                return;
            }
            // SDK archives stay octet streams: as gzip, the browser would unpack them before their hash is checked
            res.writeHead(200, { "Content-Type": TYPES[name === "" ? ".html" : extname(name)] ?? "application/octet-stream", "Cache-Control": "no-store" });
            res.end(data);
        } catch (err) {
            console.error(err);
            res.writeHead(500, { "Content-Type": "text/plain" }).end(String(err));
        }
    });
    server.listen(port, "127.0.0.1", () => console.log(`http://localhost:${port}/`));
}

const args = process.argv.slice(2);
const option = (name: string) => (args.includes(name) ? (args[args.indexOf(name) + 1] ?? "") : undefined);
if (args.includes("--lock")) {
    await lock();
} else if (args.includes("--packages")) {
    await copyPackages(resolve(option("--packages")!));
} else if (args.includes("--serve")) {
    serve(Number(option("--serve")) || 5173);
} else {
    await build(resolve(option("--out") ?? join(WEB, "dist")), args.includes("--server"));
}
