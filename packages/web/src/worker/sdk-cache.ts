/**
 * Prebuilt SDK archives (`/sdks/<target>.tar.gz`, produced by `npm run sdks` from dist/sdks/<target>) cached in the
 * Origin Private File System, falling back to IndexedDB where OPFS is unavailable. Entries are keyed by the
 * archive's SHA-256 from `/sdks/index.json`, so a re-packaged SDK invalidates the cache.
 */

import { BASE } from "../base.ts";
import type { SdkLimits, SdkVmLimits } from "../toolchain/limits.ts";
import { gunzip, untar } from "../toolchain/tar.ts";
import { toHex } from "../util/format.ts";
import { sha256 } from "../util/sha256.ts";

export interface SdkIndexEntry {
    target: string;
    file: string;
    bytes: number;
    sha256: string;
    unpackedBytes: number;
    files: number;
    archiveRoot?: string;
    idfVersion?: string;
    espMatterVersion?: string;
    binBytes?: number;
}

export interface SdkIndex {
    schema: 1;
    sdks: SdkIndexEntry[];
}

function normalizeEntry(raw: Record<string, unknown>): SdkIndexEntry {
    const target = String(raw.target ?? raw.sdk ?? "");
    const file = String(raw.file ?? raw.archive ?? `${target}.tar.gz`);
    const bytes = Number(raw.bytes ?? raw.tar_gz_bytes ?? 0);
    const sha256 = String(raw.sha256 ?? raw.tar_gz_sha256 ?? "");
    const unpackedBytes = Number(raw.unpackedBytes ?? raw.unpacked_bytes ?? 0);
    const files = Number(raw.files ?? raw.file_count ?? 0);
    const archiveRoot = typeof raw.archive_root === "string" ? raw.archive_root : undefined;
    return {
        target,
        file,
        bytes,
        sha256,
        unpackedBytes,
        files,
        archiveRoot,
        idfVersion: typeof (raw.idfVersion ?? raw.idf_version) === "string" ? String(raw.idfVersion ?? raw.idf_version) : undefined,
        espMatterVersion:
            typeof (raw.espMatterVersion ?? raw.esp_matter_version) === "string"
                ? String(raw.espMatterVersion ?? raw.esp_matter_version)
                : undefined,
        binBytes: typeof (raw.binBytes ?? raw.core_bin_bytes) === "number" ? Number(raw.binBytes ?? raw.core_bin_bytes) : undefined,
    };
}

export function stripArchiveRoot(raw: Map<string, Uint8Array>, archiveRoot?: string): Map<string, Uint8Array> {
    if (raw.has("sdk-manifest.json") && raw.has("link.rsp")) {
        return raw;
    }
    let prefix = archiveRoot;
    if (!prefix) {
        for (const k of raw.keys()) {
            if (k.endsWith("/sdk-manifest.json")) {
                prefix = k.slice(0, k.length - "sdk-manifest.json".length);
                break;
            }
        }
    }
    if (!prefix) {
        return raw;
    }
    const stripped = new Map<string, Uint8Array>();
    for (const [k, v] of raw) {
        stripped.set(k.startsWith(prefix) ? k.slice(prefix.length) : k, v);
    }
    return stripped;
}

const DB_NAME = "matterforge-sdk-cache";
const STORE = "archives";

/** For pages that come without SDKs: 150 MB are too much for the Home Assistant integration. */
const PUBLIC_SITE = "https://goloveychuk.github.io/matterforge/";
let base = BASE;

export async function fetchSdkIndex(): Promise<SdkIndex | undefined> {
    let res: Response | undefined;
    for (const site of new Set([base, PUBLIC_SITE])) {
        res = await fetch(new URL("sdks/index.json", site), { cache: "no-cache" }).catch(() => undefined);
        if (res?.ok) {
            base = site;
            break;
        }
    }
    if (!res?.ok) {
        return undefined;
    }
    try {
        const parsed = (await res.json()) as { schema?: number; sdks?: Record<string, unknown>[] };
        return {
            schema: 1,
            sdks: Array.isArray(parsed.sdks) ? parsed.sdks.map(normalizeEntry) : [],
        };
    } catch {
        return undefined;
    }
}

async function opfsDir(): Promise<FileSystemDirectoryHandle | undefined> {
    try {
        const root = await navigator.storage.getDirectory();
        return await root.getDirectoryHandle("sdks", { create: true });
    } catch {
        return undefined;
    }
}

function idb(): Promise<IDBDatabase> {
    return new Promise((resolve, reject) => {
        const req = indexedDB.open(DB_NAME, 1);
        req.onupgradeneeded = () => req.result.createObjectStore(STORE);
        req.onsuccess = () => resolve(req.result);
        req.onerror = () => reject(req.error);
    });
}

async function idbGet(key: string): Promise<Uint8Array | undefined> {
    const db = await idb();
    return new Promise((resolve, reject) => {
        const req = db.transaction(STORE).objectStore(STORE).get(key);
        req.onsuccess = () => resolve(req.result ? new Uint8Array(req.result as ArrayBuffer) : undefined);
        req.onerror = () => reject(req.error);
    });
}

async function idbPut(key: string, data: Uint8Array, replacePrefix: string): Promise<void> {
    const db = await idb();
    return new Promise((resolve, reject) => {
        const tx = db.transaction(STORE, "readwrite");
        const store = tx.objectStore(STORE);
        const keys = store.getAllKeys();
        keys.onsuccess = () => {
            for (const old of keys.result) {
                if (String(old).startsWith(replacePrefix) && old !== key) {
                    store.delete(old);
                }
            }
        };
        store.put(data.slice().buffer, key);
        tx.oncomplete = () => resolve();
        tx.onerror = () => reject(tx.error);
    });
}

const cacheName = (entry: SdkIndexEntry) => `${entry.target}-${entry.sha256.slice(0, 16)}.tar.gz`;

export type CacheBackend = "opfs" | "indexeddb" | "none";

export async function readCachedArchive(entry: SdkIndexEntry): Promise<{ data: Uint8Array; backend: CacheBackend } | undefined> {
    const dir = await opfsDir();
    if (dir) {
        try {
            const handle = await dir.getFileHandle(cacheName(entry));
            const file = await handle.getFile();
            if (file.size === entry.bytes) {
                return { data: new Uint8Array(await file.arrayBuffer()), backend: "opfs" };
            }
        } catch {
            // not cached
        }
    }
    try {
        const data = await idbGet(cacheName(entry));
        if (data && data.length === entry.bytes) {
            return { data, backend: "indexeddb" };
        }
    } catch {
        // IndexedDB unavailable (private mode)
    }
    return undefined;
}

async function writeCachedArchive(entry: SdkIndexEntry, data: Uint8Array): Promise<CacheBackend> {
    const dir = await opfsDir();
    if (dir) {
        try {
            // keep only the current archive of each target
            for await (const name of (dir as unknown as { keys(): AsyncIterable<string> }).keys()) {
                if (name.startsWith(`${entry.target}-`) && name !== cacheName(entry)) {
                    await dir.removeEntry(name);
                }
            }
            const handle = await dir.getFileHandle(cacheName(entry), { create: true });
            const writable = await handle.createWritable();
            await writable.write(data as Uint8Array<ArrayBuffer>);
            await writable.close();
            return "opfs";
        } catch {
            // createWritable is missing in some workers (Safari < 17): fall back
        }
    }
    try {
        await idbPut(cacheName(entry), data, `${entry.target}-`);
        return "indexeddb";
    } catch {
        return "none";
    }
}

const isGzip = (b: Uint8Array) => b.length >= 2 && b[0] === 0x1f && b[1] === 0x8b;

async function download(entry: SdkIndexEntry, onProgress: (done: number, total: number) => void): Promise<{ data: Uint8Array; gzipped: boolean }> {
    const res = await fetch(new URL(`sdks/${entry.file}`, base));
    if (!res.ok || !res.body) {
        throw new Error(`downloading sdks/${entry.file}: HTTP ${res.status}`);
    }
    const contentEncoding = (res.headers.get("content-encoding") ?? "").toLowerCase();
    const autoDecompressed = contentEncoding.includes("gzip");
    const expectedTotal = autoDecompressed && entry.unpackedBytes > 0 ? entry.unpackedBytes : entry.bytes;
    const hardCap = Math.max(entry.bytes, entry.unpackedBytes || entry.bytes * 6) + 8 * 1024 * 1024;

    const chunks: Uint8Array[] = [];
    let done = 0;
    const reader = res.body.getReader();
    for (;;) {
        const { value, done: end } = await reader.read();
        if (end) {
            break;
        }
        if (done + value.length > hardCap) {
            throw new Error(`sdks/${entry.file} exceeded safety limit (${hardCap} B)`);
        }
        chunks.push(value);
        done += value.length;
        onProgress(Math.min(done, expectedTotal), expectedTotal);
    }
    const out = new Uint8Array(done);
    let offset = 0;
    for (const c of chunks) {
        out.set(c, offset);
        offset += c.length;
    }

    if (isGzip(out)) {
        if (done !== entry.bytes) {
            throw new Error(`sdks/${entry.file}: got ${done} of ${entry.bytes} bytes`);
        }
        const digest = toHex(await sha256(out));
        if (digest !== entry.sha256) {
            throw new Error(`sdks/${entry.file}: SHA-256 mismatch (${digest.slice(0, 16)} != ${entry.sha256.slice(0, 16)})`);
        }
        return { data: out, gzipped: true };
    }

    // Some static hosts/proxies set Content-Encoding: gzip on .tar.gz so fetch() hands us raw tar bytes.
    return { data: out, gzipped: false };
}

export interface LoadedSdk {
    entry: SdkIndexEntry;
    files: Map<string, Uint8Array>;
    source: "memory" | CacheBackend | "network";
    manifest: SdkManifest;
}

export interface SdkManifest {
    sdk: string;
    chip: "esp32c6" | "esp32h2";
    radio: string;
    idf_version: string;
    esp_matter_version: string;
    ota_slot_bytes: number;
    manifest_placeholder: string;
    /** Absent in SDKs packaged before the firmware exported its capacities. */
    vm?: SdkVmLimits;
    limits?: SdkLimits;
    features?: string[];
    elf2image: { chip: string; args: string[] };
    flash: { files: Record<string, string>; settings: { flash_mode: string; flash_size: string; flash_freq: string } };
    cluster_wrappers: { slug: string; cluster_id: number; symbol: string }[];
}

const memory = new Map<string, LoadedSdk>();

export async function loadSdk(entry: SdkIndexEntry, onProgress: (done: number, total: number) => void): Promise<LoadedSdk> {
    const hit = memory.get(entry.target);
    if (hit && hit.entry.sha256 === entry.sha256) {
        return { ...hit, source: "memory" };
    }
    let source: LoadedSdk["source"];
    let archive: Uint8Array;
    let gzipped = true;
    const cached = await readCachedArchive(entry);
    if (cached) {
        archive = cached.data;
        gzipped = isGzip(archive);
        source = cached.backend;
    } else {
        const fetched = await download(entry, onProgress);
        archive = fetched.data;
        gzipped = fetched.gzipped;
        source = "network";
        if (gzipped) {
            await writeCachedArchive(entry, archive);
        }
    }
    const tarBytes = gzipped ? await gunzip(archive) : archive;
    const files = stripArchiveRoot(untar(tarBytes), entry.archiveRoot);
    const manifestBytes = files.get("sdk-manifest.json");
    if (!files.has("link.rsp") || !manifestBytes) {
        throw new Error(`sdks/${entry.file} is not a MatterForge SDK (no link.rsp / sdk-manifest.json)`);
    }
    const manifest = JSON.parse(new TextDecoder().decode(manifestBytes)) as SdkManifest;
    const loaded: LoadedSdk = { entry, files, source, manifest };
    memory.clear(); // ~90 MB unpacked: keep one target in memory
    memory.set(entry.target, loaded);
    return loaded;
}
