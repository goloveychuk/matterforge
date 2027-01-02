/**
 * The signing keys of devices, in IndexedDB or on a server. A backup has the same seed as `.matterforge/signing.key` of the CLI,
 * so keys move freely between the two.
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
    /** The pairing code, which goes into `fctry.bin`. */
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

const publicKeyFromSeed = async (seed: Uint8Array) => (await loadMfWasm()).public_key_from_seed(seed);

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
    return tx<ProjectKey | undefined>("readonly", s => s.get(project));
}

async function setPairingCredentials(key: ProjectKey, passcode: number, discriminator: number): Promise<ProjectKey> {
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

async function saveProjectKey(key: ProjectKey): Promise<void> {
    if (server) {
        await server.saveKey(key.project, { passcode: key.passcode, discriminator: key.discriminator });
        return;
    }
    await tx("readwrite", s => s.put(key));
}

/** Devices only take higher ones, so it is saved before it is used. By the clock, it is higher than any that an old backup knew. */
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
    if (server) {
        return server.backupKey(key.project);
    }
    return {
        format: "matterforge-signing-key",
        version: 1,
        project: key.project,
        created_at: key.createdAt,
        signing_key_hex: toHex(key.seed!),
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
