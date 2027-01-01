/**
 * Per-project Ed25519 signing keys (logic.lbc + OTA envelopes), persisted in IndexedDB with JSON export/import so
 * clearing site data never locks a fleet out of OTA. The secret is the 32-byte seed — the same 64-hex format as
 * the CLI's `.matterforge/signing.key`, so keys move freely between `matterforge` and the browser.
 *
 * `bundleSeq` (logic.lbc anti-rollback counter) is stored with the key and exported too; new values are also
 * at least the current Unix time, so a restored older backup can never produce a rolled-back sequence.
 */

import { fromHex, toHex } from "../util/format.ts";
import { loadMfWasm } from "../wasm/mf-wasm.ts";
import {
    DEFAULT_MATTER_DISCRIMINATOR,
    DEFAULT_MATTER_PASSCODE,
    generateRandomMatterCredentials,
    isValidMatterPasscode,
} from "../util/matter-qr.ts";

export interface ProjectKey {
    project: string;
    /** 32-byte Ed25519 secret seed. In server mode, it stays there. */
    seed?: Uint8Array;
    publicKey: Uint8Array;
    createdAt: string;
    lastBundleSeq: number;
    /** Per-device Matter commissioning credentials flashed into `fctry.bin` (`mf/passcode`, `mf/discrim`). */
    passcode: number;
    discriminator: number;
}

export interface KeyBackup {
    format: "matterforge-signing-key";
    version: 1;
    project: string;
    /** ISO 8601, or Unix time in ms. */
    created_at: string | number;
    /** `.matterforge/signing.key` contents. */
    signing_key_hex: string;
    /** 32-byte verify key provisioned into the `fctry` partition. */
    public_key_hex: string;
    last_bundle_seq: number;
    passcode?: number;
    discriminator?: number;
}

/** A backup without the secret. */
export type PublicKey = Omit<KeyBackup, "signing_key_hex">;

/** Keeps the keys instead of this browser, in the folders of the projects. */
export interface KeyServer {
    /** Makes a key if the project has none. */
    loadKey(project: string): Promise<PublicKey>;
    backupKey(project: string): Promise<KeyBackup>;
    /** Takes what there is in `key`. */
    saveKey(project: string, key: Partial<KeyBackup>): Promise<PublicKey>;
    newKey(project: string): Promise<PublicKey>;
}

let server: KeyServer | undefined;

export function keepKeysOn(keys: KeyServer) {
    server = keys;
}

function fromServer(project: string, key: PublicKey): ProjectKey {
    return {
        project,
        publicKey: fromHex(key.public_key_hex),
        createdAt: new Date(key.created_at).toISOString(),
        lastBundleSeq: key.last_bundle_seq,
        passcode: key.passcode ?? DEFAULT_MATTER_PASSCODE,
        discriminator: key.discriminator ?? DEFAULT_MATTER_DISCRIMINATOR,
    };
}

const DB = "matterforge";
const STORE = "signing-keys";

function open(): Promise<IDBDatabase> {
    return new Promise((resolve, reject) => {
        const req = indexedDB.open(DB, 1);
        req.onupgradeneeded = () => req.result.createObjectStore(STORE, { keyPath: "project" });
        req.onsuccess = () => resolve(req.result);
        req.onerror = () => reject(req.error);
    });
}

async function tx<T>(mode: IDBTransactionMode, fn: (store: IDBObjectStore) => IDBRequest<T>): Promise<T> {
    const db = await open();
    return new Promise((resolve, reject) => {
        const req = fn(db.transaction(STORE, mode).objectStore(STORE));
        req.onsuccess = () => resolve(req.result);
        req.onerror = () => reject(req.error);
    });
}

// PKCS#8 wrapping of a raw Ed25519 seed (RFC 8410): SEQUENCE { v0, AlgorithmIdentifier id-Ed25519, OCTET STRING { seed } }
const PKCS8_PREFIX = fromHex("302e020100300506032b657004220420");

export async function ed25519Supported(): Promise<boolean> {
    if (!crypto.subtle) {
        return false;
    }
    return crypto.subtle
        .generateKey({ name: "Ed25519" }, false, ["sign", "verify"])
        .then(() => true)
        .catch(() => false);
}

/** Derives the public key of a seed with WebCrypto (import PKCS#8, export JWK `x`). */
export async function publicKeyFromSeed(seed: Uint8Array): Promise<Uint8Array> {
    if (seed.length !== 32) {
        throw new Error(`an Ed25519 seed is 32 bytes, got ${seed.length}`);
    }
    if (!crypto.subtle) {
        return (await loadMfWasm()).public_key_from_seed(seed);
    }
    const pkcs8 = new Uint8Array(PKCS8_PREFIX.length + 32);
    pkcs8.set(PKCS8_PREFIX);
    pkcs8.set(seed, PKCS8_PREFIX.length);
    const key = await crypto.subtle.importKey("pkcs8", pkcs8, { name: "Ed25519" }, true, ["sign"]);
    const jwk = await crypto.subtle.exportKey("jwk", key);
    if (!jwk.x) {
        throw new Error("WebCrypto did not export the Ed25519 public key");
    }
    const b64 = jwk.x.replace(/-/g, "+").replace(/_/g, "/");
    return Uint8Array.from(atob(b64.padEnd(Math.ceil(b64.length / 4) * 4, "=")), c => c.charCodeAt(0));
}

export async function generateProjectKey(project: string): Promise<ProjectKey> {
    if (server) {
        return fromServer(project, await server.newKey(project));
    }
    const seed = crypto.getRandomValues(new Uint8Array(32));
    const { passcode, discriminator } = generateRandomMatterCredentials();
    const key: ProjectKey = {
        project,
        seed,
        publicKey: await publicKeyFromSeed(seed),
        createdAt: new Date().toISOString(),
        lastBundleSeq: 0,
        passcode,
        discriminator,
    };
    await saveProjectKey(key);
    return key;
}

export async function loadProjectKey(project: string): Promise<ProjectKey | undefined> {
    if (server) {
        return fromServer(project, await server.loadKey(project));
    }
    const row = await tx<Partial<ProjectKey> | undefined>("readonly", s => s.get(project) as IDBRequest<Partial<ProjectKey> | undefined>);
    if (!row || !row.seed || !row.publicKey) {
        return undefined;
    }
    let passcode = row.passcode;
    let discriminator = row.discriminator;
    let migrated = false;
    if (typeof passcode !== "number" || !isValidMatterPasscode(passcode) || typeof discriminator !== "number" || discriminator < 0 || discriminator > 0x0fff) {
        const fresh = generateRandomMatterCredentials();
        passcode = fresh.passcode;
        discriminator = fresh.discriminator;
        migrated = true;
    }
    const key: ProjectKey = {
        project: row.project ?? project,
        seed: new Uint8Array(row.seed),
        publicKey: new Uint8Array(row.publicKey),
        createdAt: row.createdAt ?? new Date().toISOString(),
        lastBundleSeq: row.lastBundleSeq ?? 0,
        passcode,
        discriminator,
    };
    if (migrated) {
        await saveProjectKey(key);
    }
    return key;
}

export async function setPairingCredentials(key: ProjectKey, passcode: number, discriminator: number): Promise<ProjectKey> {
    key.passcode = passcode;
    key.discriminator = discriminator;
    await saveProjectKey(key);
    return key;
}

export async function regeneratePairingCredentials(key: ProjectKey): Promise<ProjectKey> {
    const { passcode, discriminator } = generateRandomMatterCredentials();
    return setPairingCredentials(key, passcode, discriminator);
}

export async function useDefaultPairingCredentials(key: ProjectKey): Promise<ProjectKey> {
    return setPairingCredentials(key, DEFAULT_MATTER_PASSCODE, DEFAULT_MATTER_DISCRIMINATOR);
}

export async function saveProjectKey(key: ProjectKey): Promise<void> {
    if (server) {
        await server.saveKey(key.project, { passcode: key.passcode, discriminator: key.discriminator });
        return;
    }
    await tx("readwrite", s => s.put(key));
}

export async function listProjectKeys(): Promise<ProjectKey[]> {
    return tx<ProjectKey[]>("readonly", s => s.getAll() as IDBRequest<ProjectKey[]>);
}

/** Next strictly monotonic bundle sequence for `project` (persisted before it is used). */
export async function nextBundleSeq(key: ProjectKey): Promise<number> {
    const seq = Math.max(key.lastBundleSeq + 1, Math.floor(Date.now() / 1000));
    key.lastBundleSeq = seq;
    await saveProjectKey(key);
    if (seq > 0xffffffff) {
        throw new Error(`the sequence ${seq} does not fit into 32 bits`);
    }
    return seq;
}

/** The backup of a key, wherever it is kept. */
export async function backupKey(key: ProjectKey): Promise<KeyBackup> {
    return server ? server.backupKey(key.project) : exportKey(key);
}

export function exportKey(key: ProjectKey): KeyBackup {
    if (!key.seed) {
        throw new Error("the secret of this key is on the server");
    }
    return {
        format: "matterforge-signing-key",
        version: 1,
        project: key.project,
        created_at: key.createdAt,
        signing_key_hex: toHex(key.seed),
        public_key_hex: toHex(key.publicKey),
        last_bundle_seq: key.lastBundleSeq,
        passcode: key.passcode,
        discriminator: key.discriminator,
    };
}

/** Accepts a KeyBackup JSON or a raw `.matterforge/signing.key` (64 hex chars). */
export async function importKey(project: string, text: string): Promise<ProjectKey> {
    let seedHex: string;
    let backup: Partial<KeyBackup> = {};
    const trimmed = text.trim();
    if (trimmed.startsWith("{")) {
        backup = JSON.parse(trimmed) as Partial<KeyBackup>;
        if (backup.format !== "matterforge-signing-key" || typeof backup.signing_key_hex !== "string") {
            throw new Error("not a MatterForge signing key backup");
        }
        seedHex = backup.signing_key_hex;
    } else {
        seedHex = trimmed;
    }
    if (server) {
        return fromServer(project, await server.saveKey(project, { ...backup, signing_key_hex: seedHex }));
    }
    const seed = fromHex(seedHex);
    if (seed.length !== 32) {
        throw new Error("expected a 32-byte Ed25519 seed (64 hex characters)");
    }
    const publicKey = await publicKeyFromSeed(seed);
    if (backup.public_key_hex && backup.public_key_hex.toLowerCase() !== toHex(publicKey)) {
        throw new Error("backup is corrupted: public_key_hex does not match signing_key_hex");
    }
    const existing = await loadProjectKey(project);
    const creds =
        typeof backup.passcode === "number" && isValidMatterPasscode(backup.passcode) && typeof backup.discriminator === "number"
            ? { passcode: backup.passcode, discriminator: backup.discriminator & 0x0fff }
            : existing
              ? { passcode: existing.passcode, discriminator: existing.discriminator }
              : generateRandomMatterCredentials();
    const key: ProjectKey = {
        project,
        seed,
        publicKey,
        createdAt: new Date(backup.created_at ?? Date.now()).toISOString(),
        lastBundleSeq: Math.max(backup.last_bundle_seq ?? 0, existing?.lastBundleSeq ?? 0),
        passcode: creds.passcode,
        discriminator: creds.discriminator,
    };
    await saveProjectKey(key);
    return key;
}
