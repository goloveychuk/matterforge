/**
 * The firmware images that devices got from this browser, in IndexedDB by their id, to send the next update to a Wi-Fi
 * device as a delta. Losing them only makes that update larger.
 */

const DB = "matterforge-firmware";
const STORE = "images";
const KEPT = 10;

interface Row {
    id: string;
    data: Uint8Array;
    storedAt: number;
}

function open(): Promise<IDBDatabase> {
    return new Promise((resolve, reject) => {
        const req = indexedDB.open(DB, 1);
        req.onupgradeneeded = () => req.result.createObjectStore(STORE, { keyPath: "id" }).createIndex("storedAt", "storedAt");
        req.onsuccess = () => resolve(req.result);
        req.onerror = () => reject(req.error);
    });
}

async function tx<T>(mode: IDBTransactionMode, fn: (store: IDBObjectStore) => IDBRequest<T>): Promise<T> {
    const db = await open();
    try {
        return await new Promise((resolve, reject) => {
            const req = fn(db.transaction(STORE, mode).objectStore(STORE));
            req.onsuccess = () => resolve(req.result);
            req.onerror = () => reject(req.error);
        });
    } finally {
        db.close();
    }
}

/** `firmware_id` of `GET /api/status`: the SHA-256 at the end of a firmware.bin. */
export function firmwareId(firmware: Uint8Array): string {
    return Array.from(firmware.subarray(-32), b => b.toString(16).padStart(2, "0")).join("");
}

export async function rememberFirmware(firmware: Uint8Array): Promise<void> {
    await tx("readwrite", s => s.put({ id: firmwareId(firmware), data: firmware, storedAt: Date.now() } satisfies Row));
    const ids = await tx("readonly", s => s.index("storedAt").getAllKeys());
    for (const id of ids.slice(0, -KEPT)) {
        await tx("readwrite", s => s.delete(id));
    }
}

export async function recallFirmware(id: string): Promise<Uint8Array | undefined> {
    const row = await tx<Row | undefined>("readonly", s => s.get(id) as IDBRequest<Row | undefined>);
    return row?.data;
}
