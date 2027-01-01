export function formatBytes(n: number): string {
    if (n < 1024) {
        return `${n} B`;
    }
    if (n < 1024 * 1024) {
        return `${(n / 1024).toFixed(1)} KiB`;
    }
    return `${(n / 1048576).toFixed(2)} MiB`;
}

export function hex(n: number, width = 4): string {
    return `0x${n.toString(16).padStart(width, "0")}`;
}

export function toHex(bytes: Uint8Array): string {
    return Array.from(bytes, b => b.toString(16).padStart(2, "0")).join("");
}

export function fromHex(text: string): Uint8Array {
    const clean = text.trim().toLowerCase();
    if (!/^([0-9a-f]{2})*$/.test(clean)) {
        throw new Error("invalid hex string");
    }
    const out = new Uint8Array(clean.length / 2);
    for (let i = 0; i < out.length; i++) {
        out[i] = parseInt(clean.slice(i * 2, i * 2 + 2), 16);
    }
    return out;
}

export function errorMessage(err: unknown): string {
    return err instanceof Error ? err.message : String(err);
}

export function download(name: string, data: Uint8Array | string, type = "application/octet-stream") {
    const blob = new Blob([typeof data === "string" ? data : (data as Uint8Array<ArrayBuffer>)], { type });
    const url = URL.createObjectURL(blob);
    const a = document.createElement("a");
    a.href = url;
    a.download = name;
    a.click();
    setTimeout(() => URL.revokeObjectURL(url), 10_000);
}

const UNITS: readonly [Intl.RelativeTimeFormatUnit, number][] = [["day", 86_400_000], ["hour", 3_600_000], ["minute", 60_000]];

/** "2 hours ago", or the date if it is long ago. */
export function ago(ms: number, now = Date.now()): string {
    const since = now - ms;
    if (since > 7 * 86_400_000) {
        return new Date(ms).toLocaleDateString();
    }
    const [unit, size] = UNITS.find(([, size]) => since >= size) ?? [];
    return unit && size ? new Intl.RelativeTimeFormat("en", { numeric: "auto" }).format(-Math.floor(since / size), unit) : "just now";
}
