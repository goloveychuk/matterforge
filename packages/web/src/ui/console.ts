/**
 * Live USB serial console: ESP-IDF log lines coloured by level, and MatterForge tags (`mf_vm` JS console, `mf_ota`,
 * `mf_logic`) highlighted. It also finds the Matter onboarding payload (QR `MT:…` + manual pairing code). Not React: a
 * board can print faster than that renders.
 */

const MAX_LINES = 5000;
// eslint-disable-next-line no-control-regex
const ANSI = /\x1b\[[0-9;]*[A-Za-z]/g;
const LEVEL = /^([EWIDV]) \(\d+\) ([\w.-]+):/;
const QR = /MT:[0-9A-Z.\-]{19,}/;
const MANUAL = /Manual pairing code:\s*\[?(\d{11}|\d{21})\]?/i;

export interface Onboarding {
    qr?: string;
    manual?: string;
}

function div(className: string, text = ""): HTMLElement {
    const element = document.createElement("div");
    element.className = className;
    element.textContent = text;
    return element;
}

export class SerialConsole {
    readonly element = div("console-out mono");
    /** The device printed its pairing codes, or they are gone with the rest of the text. */
    onOnboarding: ((codes: Onboarding) => void) | undefined;
    #partial = "";
    #autoscroll = true;
    #lines = 0;
    #codes: Onboarding = {};

    constructor() {
        this.element.addEventListener("scroll", () => {
            const el = this.element;
            // Without a height it is not on the screen
            if (el.clientHeight) {
                this.#autoscroll = el.scrollTop + el.clientHeight >= el.scrollHeight - 8;
            }
        });
    }

    /** To the end, after it was not on the screen. */
    shown() {
        if (this.#autoscroll) {
            this.element.scrollTop = this.element.scrollHeight;
        }
    }

    write(text: string) {
        const data = this.#partial + text.replace(ANSI, "").replace(/\r\n?/g, "\n");
        const lines = data.split("\n");
        this.#partial = lines.pop() ?? "";
        for (const line of lines) {
            this.#line(line);
        }
    }

    note(text: string, kind: "info" | "warn" | "error" = "info") {
        this.#append(div(`line note ${kind}`, text));
    }

    clear() {
        this.element.replaceChildren();
        this.#lines = 0;
        this.#autoscroll = true;
        this.#codes = {};
        this.onOnboarding?.(this.#codes);
    }

    #line(line: string) {
        const m = LEVEL.exec(line);
        const classes = ["line"];
        if (m) {
            classes.push(`lvl-${m[1]}`);
            if (m[2] === "mf_vm" || m[2] === "vm_task") {
                classes.push("tag-js");
            } else if (m[2].startsWith("mf_ota") || m[2] === "mf_logic" || m[2] === "mf_matter_ota") {
                classes.push("tag-ota");
            }
        }
        const qr = QR.exec(line)?.[0];
        const manual = MANUAL.exec(line)?.[1];
        if (qr || manual) {
            classes.push("tag-pairing");
            this.#codes = { qr: qr ?? this.#codes.qr, manual: manual ?? this.#codes.manual };
            this.onOnboarding?.(this.#codes);
        }
        this.#append(div(classes.join(" "), line));
    }

    #append(el: HTMLElement) {
        this.element.append(el);
        if (++this.#lines > MAX_LINES) {
            this.element.firstElementChild?.remove();
            this.#lines--;
        }
        this.shown();
    }
}
