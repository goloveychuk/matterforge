/**
 * Client of `matterforge serve` (crates/mf-cli/src/serve.rs): devices on MatterForge's own Matter fabric. The server is
 * on the same origin, or behind the proxy of `node build.ts --serve`; the public site has none. In Home Assistant, the
 * devices are those of its Matter fabric (custom_components/matterforge/boards.py).
 */

import { formatBytes } from "../util/format.ts";

export interface PushStatus {
    id: number;
    /** building: only in Home Assistant. */
    state: "building" | "waiting" | "downloading" | "installing" | "checking" | "done" | "rolledBack" | "failed";
    /** downloading: percent, rolledBack: the version that runs, failed: why. */
    detail: number | string | null;
    final: boolean;
    /** What is sent, and the size of the whole update: a delta is smaller. */
    bytes: number;
    wholeBytes: number;
}

/** A number on our own fabric. Home Assistant has others. */
export type NodeId = number | string;

export interface FabricNode {
    id: NodeId;
    name: string;
    /** Not yet: it was flashed, and joins by itself once it is paired with another app. */
    joined: boolean;
    push: PushStatus | null;
    /** What it runs, if that is known. */
    project: string | null;
    /** It is in Home Assistant, which also sends its updates. */
    homeAssistant?: boolean;
    /** The same board on our own fabric, from before Home Assistant sent the updates. */
    twin?: number | null;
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
    status = (id: NodeId) => this.call<NodeStatus>("GET", `nodes/${id}`);
    pair = (code: string, name: string) => this.call<{ id: number; name: string }>("POST", "nodes", JSON.stringify({ code, name }));
    /** `forget`: only here, for a device that no longer exists. */
    remove = (id: NodeId, forget = false) => this.call<unknown>("DELETE", `nodes/${id}${forget ? "?forget=1" : ""}`);
    openPairing = (id: NodeId, minutes: number) => this.call<PairingWindow>("POST", `nodes/${id}/pairing`, JSON.stringify({ minutes }));
    closePairing = (id: NodeId) => this.call<unknown>("DELETE", `nodes/${id}/pairing`);

    async call<T>(method: string, path: string, body?: BodyInit): Promise<T> {
        const res = await this.#request(method, path, body);
        // A static host answers with a page of its own, and the proxy of build.ts with an empty one
        const json = res.headers.get("Content-Type")?.startsWith("application/json");
        if (!json) {
            throw new FabricError("offline", "the MatterForge server is not running");
        }
        const value = (await res.json()) as T & { error?: string };
        if (!res.ok) {
            throw new FabricError(res.status === 401 ? "locked" : "failed", value.error ?? `HTTP ${res.status}`);
        }
        return value;
    }

    /** A file. */
    async bytes(path: string): Promise<Uint8Array> {
        const res = await this.#request("GET", path);
        if (!res.ok) {
            throw new FabricError("failed", `HTTP ${res.status}: build it again`);
        }
        return new Uint8Array(await res.arrayBuffer());
    }

    async #request(method: string, path: string, body?: BodyInit): Promise<Response> {
        try {
            return await this.#send(path, { method, body, cache: "no-store" });
        } catch {
            throw new FabricError("offline", "the MatterForge server does not answer");
        }
    }
}

export function describePush(push: PushStatus): string {
    switch (push.state) {
        case "building":
            return "building the update…";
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
