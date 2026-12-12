/** Feature detection for everything the IDE needs beyond plain ES2022. */

export interface BrowserSupport {
    secureContext: boolean;
    webSerial: boolean;
    moduleWorkers: boolean;
    compressionStreams: boolean;
    opfs: boolean;
    indexedDb: boolean;
    /** Chrome 142+ Local Network Access: `fetch(..., { targetAddressSpace: "local" })`. */
    localNetworkAccess: boolean;
    onLocalhost: boolean;
    browser: "chromium" | "firefox" | "safari" | "other";
}

export function detectBrowser(): BrowserSupport["browser"] {
    const ua = navigator.userAgent;
    if (/Firefox\//.test(ua)) {
        return "firefox";
    }
    if (/Chrome\/|Chromium\/|Edg\//.test(ua)) {
        return "chromium";
    }
    if (/Safari\//.test(ua)) {
        return "safari";
    }
    return "other";
}

export function detectSupport(): BrowserSupport {
    const host = location.hostname;
    return {
        secureContext: window.isSecureContext,
        webSerial: "serial" in navigator,
        moduleWorkers: typeof Worker !== "undefined",
        compressionStreams: typeof DecompressionStream !== "undefined",
        opfs: typeof navigator.storage?.getDirectory === "function",
        indexedDb: typeof indexedDB !== "undefined",
        localNetworkAccess: "targetAddressSpace" in Request.prototype,
        onLocalhost: host === "localhost" || host === "127.0.0.1" || host === "[::1]",
        browser: detectBrowser(),
    };
}

export function webSerialHint(support: BrowserSupport): string | undefined {
    if (support.webSerial) {
        return undefined;
    }
    if (!support.secureContext) {
        return "Web Serial needs a secure context: open the IDE over https:// or http://localhost.";
    }
    switch (support.browser) {
        case "firefox":
            return "Firefox has no Web Serial: flash from Chrome/Edge, or download the .ota / use `matterforge flash`.";
        case "safari":
            return "Safari has no Web Serial: flash from Chrome/Edge, or download the .ota / use `matterforge flash`.";
        default:
            return "This browser has no Web Serial API: use Chrome or Edge 89+ for USB flashing.";
    }
}
