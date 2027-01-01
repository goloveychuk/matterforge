/**
 * Prebuilt SDK archives, cached in the Origin Private File System, or in IndexedDB where that is unavailable. Which ones, is
 * decided when the page is built: it has their SHA-256 and takes nothing else, whatever the server sends.
 */

import pins from "../../public/sdks/index.json?pins";
import type { SdkLimits, SdkVmLimits } from "../toolchain/limits.ts";
import { gunzip, untar } from "../toolchain/tar.ts";
import { downloadArchive } from "./sdk-download.ts";

export const sdkPin = (target: string): SdkPin | undefined => pins.find(pin => pin.target === target);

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

const cacheName = (entry: SdkPin) => `${entry.target}-${entry.sha256.slice(0, 16)}.tar.gz`;

export type CacheBackend = "opfs" | "indexeddb" | "none";

export async function readCachedArchive(entry: SdkPin): Promise<{ data: Uint8Array; backend: CacheBackend } | undefined> {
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

async function writeCachedArchive(entry: SdkPin, data: Uint8Array): Promise<CacheBackend> {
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

export interface LoadedSdk {
    entry: SdkPin;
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

export async function loadSdk(entry: SdkPin, onProgress: (done: number, total: number) => void): Promise<LoadedSdk> {
    const hit = memory.get(entry.target);
    if (hit && hit.entry.sha256 === entry.sha256) {
        return { ...hit, source: "memory" };
    }
    let source: LoadedSdk["source"];
    let archive: Uint8Array;
    const cached = await readCachedArchive(entry);
    if (cached) {
        archive = cached.data;
        source = cached.backend;
    } else {
        archive = await downloadArchive(entry, onProgress);
        source = "network";
        await writeCachedArchive(entry, archive);
    }
    const files = stripArchiveRoot(untar(await gunzip(archive)), entry.archiveRoot);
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
