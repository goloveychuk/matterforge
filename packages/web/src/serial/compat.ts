/** Why this browser cannot use the USB port, if it cannot. */
export function webSerialHint(): string | undefined {
    const agent = navigator.userAgent;
    if ("serial" in navigator) {
        return undefined;
    }
    if (!window.isSecureContext) {
        return "Web Serial needs a secure context: open the IDE over https:// or http://localhost.";
    }
    // Chrome and Edge say that they are Safari too
    const name = /Firefox\//.test(agent) ? "Firefox" : /Safari\//.test(agent) && !/(Chrome|Chromium|Edg)\//.test(agent) ? "Safari" : undefined;
    return name
        ? `${name} has no Web Serial: flash from Chrome/Edge, or download the .ota / use \`matterforge flash\`.`
        : "This browser has no Web Serial API: use Chrome or Edge 89+ for USB flashing.";
}
