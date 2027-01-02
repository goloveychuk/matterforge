/** Gets an SDK archive from next to the page. */

import { BASE } from "../base.ts";
import { toHex } from "../util/format.ts";

/** Throws unless `data` is the archive that the page was built with. */
async function checkArchive(entry: SdkPin, data: Uint8Array): Promise<void> {
    const digest = toHex(new Uint8Array(await crypto.subtle.digest("SHA-256", data as Uint8Array<ArrayBuffer>)));
    if (digest !== entry.sha256) {
        throw new Error(
            `sdks/${entry.file} is not the SDK that this page was built with (SHA-256 ${digest.slice(0, 16)}… instead of ${entry.sha256.slice(0, 16)}…). ` +
                "Reload the page: there may be a newer version of it.",
        );
    }
}

export async function downloadArchive(entry: SdkPin, onProgress: (done: number, total: number) => void): Promise<Uint8Array> {
    if (!crypto.subtle) {
        throw new Error("the browser can only check the firmware SDK on https:// and http://localhost: open this page there to build");
    }
    // The hash in the URL keeps HTTP caches from answering with the archive of another version
    const res = await fetch(new URL(`sdks/${entry.file}?${entry.sha256.slice(0, 16)}`, BASE));
    if (!res.ok || !res.body) {
        const why = res.headers.get("Content-Type")?.startsWith("text/plain") ? (await res.text()).slice(0, 300) : "";
        throw new Error(`downloading sdks/${entry.file}: ${why || `HTTP ${res.status}`}`);
    }
    const out = new Uint8Array(entry.bytes);
    let done = 0;
    const reader = res.body.getReader();
    for (;;) {
        const { value, done: end } = await reader.read();
        if (end) {
            break;
        }
        if (done + value.length > entry.bytes) {
            await reader.cancel();
            throw new Error(`sdks/${entry.file} is larger than the SDK that this page was built with. Reload the page: there may be a newer version of it.`);
        }
        out.set(value, done);
        done += value.length;
        onProgress(done, entry.bytes);
    }
    await checkArchive(entry, out.subarray(0, done));
    return out;
}
