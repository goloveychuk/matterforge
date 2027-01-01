/**
 * LAN push to a Wi-Fi device's `POST /api/ota` (firmware/core logic_http.c, CORS + Private-Network preflight).
 *
 * An https:// page may only reach http://<lan-ip> through Chrome 142+ Local Network Access
 * (`fetch(url, { targetAddressSpace: "local" })`, after the user grants the permission); on localhost plain fetch
 * works. Safari/Firefox and Thread devices (no IP HTTP server) use the Matter `.ota` file or `matterforge push`.
 */

import type { BrowserSupport } from "../serial/compat.ts";

type LocalRequestInit = RequestInit & { targetAddressSpace?: "local" | "private" | "public" };

export function lanPushAvailable(support: BrowserSupport): boolean {
    return support.localNetworkAccess || support.onLocalhost;
}

export const LAN_PUSH_HINT =
    "LAN push needs Chrome 142+ (Local Network Access) or the IDE on localhost. On Safari/Firefox, or for Thread " +
    "devices, download the .ota for Home Assistant's Matter Server, or run `matterforge push <host>`.";

function deviceUrl(host: string, path: string): URL {
    const base = /^https?:\/\//.test(host) ? host : `http://${host}`;
    return new URL(path, base);
}

function init(support: BrowserSupport, extra: RequestInit): LocalRequestInit {
    const req: LocalRequestInit = { mode: "cors", cache: "no-store", ...extra };
    if (support.localNetworkAccess) {
        req.targetAddressSpace = "local";
    }
    return req;
}

async function parse(res: Response): Promise<unknown> {
    const text = await res.text();
    try {
        return JSON.parse(text);
    } catch {
        return text;
    }
}

/** `GET /api/status`: running firmware, logic slots and bundle sequence. */
export async function deviceStatus(host: string, support: BrowserSupport): Promise<unknown> {
    const res = await fetch(deviceUrl(host, "/api/status"), init(support, { method: "GET", signal: AbortSignal.timeout(5000) }));
    if (!res.ok) {
        throw new Error(`GET /api/status: HTTP ${res.status}`);
    }
    return parse(res);
}

/** How to reach the firmware images from here and make deltas; `undefined`: then the whole update goes out. */
export interface DeltaSource {
    recall(id: string): Promise<Uint8Array | undefined>;
    make(base: Uint8Array, update: Uint8Array): Uint8Array | Promise<Uint8Array>;
}

const TRIAL_MS = 60_000;

/**
 * Sends a signed MFOT / MFFW: as the difference to the firmware of the device if we have that, else, or if the device does
 * not take it, completely. Waits for the trial of the last update first, during which a device refuses the next one.
 */
export async function updateDevice(
    host: string,
    update: Uint8Array,
    source: DeltaSource | undefined,
    support: BrowserSupport,
    note: (text: string) => void,
    pauseMs = 2000,
): Promise<unknown> {
    const read = async () => (await deviceStatus(host, support)) as { firmware_id?: unknown; firmware_state?: unknown } | null;
    let status = await read();
    const since = Date.now();
    if (status?.firmware_state === "PendingVerify") {
        note("waiting for the device to finish the trial of its last update…");
    }
    while (status?.firmware_state === "PendingVerify" && Date.now() - since < TRIAL_MS) {
        await new Promise(resolve => setTimeout(resolve, pauseMs));
        status = await read();
    }
    const id = status?.firmware_id;
    const base = source && typeof id === "string" && id ? await source.recall(id).catch(() => undefined) : undefined;
    const delta = base && (await source?.make(base, update));
    if (delta && delta.length < update.length) {
        note(`sending ${delta.length} bytes instead of ${update.length}…`);
        try {
            return await pushOta(host, delta, support);
        } catch (err) {
            if (!(err instanceof RefusedError)) {
                throw err;
            }
            note(`the device refused the delta (${err.message})`);
        }
    }
    note(`sending all ${update.length} bytes…`);
    return pushOta(host, update, support);
}

/** The device looked at the payload and does not want it. */
class RefusedError extends Error {}

/** `POST /api/ota` with a signed MFFW or MFOT, or one as a delta (MFD1). */
export async function pushOta(host: string, payload: Uint8Array, support: BrowserSupport): Promise<unknown> {
    const res = await fetch(
        deviceUrl(host, "/api/ota"),
        init(support, {
            method: "POST",
            headers: { "Content-Type": "application/octet-stream" },
            body: payload as Uint8Array<ArrayBuffer>,
            signal: AbortSignal.timeout(120_000),
        }),
    );
    const body = await parse(res);
    if (!res.ok) {
        const message = typeof body === "object" && body && "error" in body ? String((body as { error: unknown }).error) : String(body);
        const text = `POST /api/ota: HTTP ${res.status} ${message}`;
        throw res.status === 400 ? new RefusedError(text) : new Error(text);
    }
    return body;
}
