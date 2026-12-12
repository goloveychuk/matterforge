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

/** `POST /api/ota` with a signed MTLG (logic.lbc), MFFW or MFOT payload. */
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
        throw new Error(`POST /api/ota: HTTP ${res.status} ${message}`);
    }
    return body;
}
