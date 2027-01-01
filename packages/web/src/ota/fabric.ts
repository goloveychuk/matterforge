/**
 * Client of `matterforge serve` (crates/mf-cli/src/serve.rs): devices on MatterForge's own Matter fabric. The server is
 * on the same origin, or behind the proxy of `node build.ts --serve`; the public site has none.
 */

import { formatBytes, fromHex } from "../util/format.ts";

export interface PushStatus {
    id: number;
    state: "waiting" | "downloading" | "installing" | "checking" | "done" | "rolledBack" | "failed";
    /** downloading: percent, rolledBack: the version that runs, failed: why. */
    detail: number | string | null;
    final: boolean;
    /** What is sent, and the size of the whole update: a delta is smaller. */
    bytes: number;
    wholeBytes: number;
}

export interface FabricNode {
    id: number;
    name: string;
    /** Not yet: it was flashed, and joins by itself once it is paired with another app. */
    joined: boolean;
    push: PushStatus | null;
}

export interface PairedApp {
    vendor: string | null;
    vendorId: number;
    label: string;
    ours: boolean;
}

export interface NodeStatus {
    productName: string;
    version: number;
    updating: boolean;
    apps: PairedApp[];
}

export interface PairingWindow {
    qr: string;
    manualCode: string;
    /** Unix time in ms. */
    expiresAt: number;
}

/** `offline`: no server here. `locked`: there is one, but this page does not have its token. */
export class FabricError extends Error {
    readonly kind: "offline" | "locked" | "failed";

    constructor(kind: FabricError["kind"], message: string) {
        super(message);
        this.kind = kind;
    }
}

/** The token in the link that `matterforge serve` prints (`#token=…`). */
export function tokenFromHash(hash: string): string | undefined {
    return /^#token=([0-9a-f]{32})$/.exec(hash)?.[1];
}

/** Sends a request to the API. `path` is what follows `/api/`. */
export type Send = (path: string, init: RequestInit) => Promise<Response>;

const withToken = (token: string): Send => (path, init) => fetch(`/api/${path}`, { ...init, headers: { Authorization: `Bearer ${token}` } });

export class FabricClient {
    readonly #send: Send;

    /** With the token of the server, or through a page that signs the requests in. */
    constructor(access: string | Send) {
        this.#send = typeof access === "string" ? withToken(access) : access;
    }

    nodes = () => this.call<FabricNode[]>("GET", "nodes");
    /** Membership of the fabric for a board that is about to be flashed. It has a private key, which the server does not keep. */
    provision = async (mac: string, name: string) => {
        const made = await this.call<{ id: number; identity: string }>("POST", "provision", JSON.stringify({ mac, name }));
        return { id: made.id, identity: fromHex(made.identity) };
    };
    status = (id: number) => this.call<NodeStatus>("GET", `nodes/${id}`);
    pair = (code: string, name: string) => this.call<{ id: number; name: string }>("POST", "nodes", JSON.stringify({ code, name }));
    /** `forget`: only here, for a device that no longer exists. */
    remove = (id: number, forget = false) => this.call<unknown>("DELETE", `nodes/${id}${forget ? "?forget=1" : ""}`);
    /** The firmware.bin that a board got over USB, so that its next update can be a delta. */
    setFirmware = (id: number, firmware: Uint8Array) => this.call<unknown>("POST", `nodes/${id}/firmware`, firmware as Uint8Array<ArrayBuffer>);
    /** A signed MFOT or MFFW. The server sends it as a delta if it can. */
    push = (id: number, payload: Uint8Array) => this.call<{ id: number }>("POST", `nodes/${id}/push`, payload as Uint8Array<ArrayBuffer>);
    openPairing = (id: number, minutes: number) => this.call<PairingWindow>("POST", `nodes/${id}/pairing`, JSON.stringify({ minutes }));
    closePairing = (id: number) => this.call<unknown>("DELETE", `nodes/${id}/pairing`);

    async call<T>(method: string, path: string, body?: BodyInit): Promise<T> {
        let res: Response;
        try {
            res = await this.#send(path, { method, body, cache: "no-store" });
        } catch {
            throw new FabricError("offline", "matterforge serve does not answer");
        }
        // A static host answers with a page of its own, and the proxy of build.ts with an empty one
        const json = res.headers.get("Content-Type")?.startsWith("application/json");
        if (!json) {
            throw new FabricError("offline", "matterforge serve is not running");
        }
        const value = (await res.json()) as T & { error?: string };
        if (!res.ok) {
            throw new FabricError(res.status === 401 ? "locked" : "failed", value.error ?? `HTTP ${res.status}`);
        }
        return value;
    }
}

export function describePush(push: PushStatus): string {
    switch (push.state) {
        case "waiting":
            return "waiting for the device to fetch it…";
        case "downloading":
            return `downloading ${push.detail}% of ${formatBytes(push.bytes)}${push.bytes < push.wholeBytes ? ` instead of ${formatBytes(push.wholeBytes)}` : ""}`;
        case "installing":
            return "installing: the device checks it and restarts…";
        case "checking":
            return "running on trial: checking that it keeps running…";
        case "done":
            return "updated";
        case "rolledBack":
            return `not updated: the device refused it or went back, and runs version ${push.detail}`;
        case "failed":
            return `failed: ${push.detail}`;
    }
}

export function describeApps(apps: readonly PairedApp[]): string {
    const others = apps.filter(app => !app.ours).map(app => app.vendor ?? (app.label || `vendor 0x${app.vendorId.toString(16)}`));
    return others.length ? others.join(", ") : "no other app";
}
