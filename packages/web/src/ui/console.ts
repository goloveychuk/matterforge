/**
 * Live USB serial console: ESP-IDF log lines coloured by level, MatterForge tags (`mf_vm` JS console, `mf_ota`,
 * `mf_logic`) highlighted, and the Matter onboarding payload (QR `MT:…` + manual pairing code) pinned on top.
 */

import { clear, h } from "./dom.ts";
import { copyText } from "../util/clipboard.ts";

const MAX_LINES = 5000;
// eslint-disable-next-line no-control-regex
const ANSI = /\x1b\[[0-9;]*[A-Za-z]/g;
const LEVEL = /^([EWIDV]) \(\d+\) ([\w.-]+):/;
const QR = /MT:[0-9A-Z.\-]{19,}/;
const MANUAL = /Manual pairing code:\s*\[?(\d{11}|\d{21})\]?/i;

export class SerialConsole {
    readonly element: HTMLElement;
    readonly #out: HTMLElement;
    readonly #pairing: HTMLElement;
    #partial = "";
    #autoscroll = true;
    #lines = 0;
    #qr?: string;
    #manual?: string;

    constructor() {
        this.#out = h("div", { class: "console-out mono" });
        this.#pairing = h("div", { class: "pairing", hidden: true });
        this.#out.addEventListener("scroll", () => {
            const el = this.#out;
            this.#autoscroll = el.scrollTop + el.clientHeight >= el.scrollHeight - 8;
        });
        this.element = h("div", { class: "console" }, this.#pairing, this.#out);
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
        this.#append(h("div", { class: `line note ${kind}` }, text));
    }

    clear() {
        this.#out.replaceChildren();
        this.#lines = 0;
        this.#qr = undefined;
        this.#manual = undefined;
        this.#pairing.hidden = true;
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
            this.#qr = qr ?? this.#qr;
            this.#manual = manual ?? this.#manual;
            this.#renderPairing();
        }
        this.#append(h("div", { class: classes.join(" ") }, line));
    }

    #renderPairing() {
        this.#pairing.hidden = false;
        clear(
            this.#pairing,
            h("span", { class: "pairing-title" }, "Matter onboarding"),
            this.#qr
                ? h(
                      "a",
                      { href: `https://project-chip.github.io/connectedhomeip/qrcode.html?data=${encodeURIComponent(this.#qr)}`, target: "_blank", rel: "noopener" },
                      `QR ${this.#qr}`,
                  )
                : null,
            this.#manual ? h("span", { class: "mono" }, `manual code ${this.#manual}`) : null,
            this.#qr ? h("button", { class: "btn small", onclick: () => copyText(this.#qr!) }, "copy") : null,
        );
    }

    #append(el: HTMLElement) {
        this.#out.append(el);
        if (++this.#lines > MAX_LINES) {
            this.#out.firstElementChild?.remove();
            this.#lines--;
        }
        if (this.#autoscroll) {
            this.#out.scrollTop = this.#out.scrollHeight;
        }
    }
}
