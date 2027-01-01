/** The Devices tab: devices on MatterForge's own Matter fabric, through `matterforge serve`. */

import { describeApps, describePush, FabricClient, FabricError, type FabricNode, type NodeStatus, type PairingWindow } from "../ota/fabric.ts";
import { copyText } from "../util/clipboard.ts";
import { errorMessage } from "../util/format.ts";
import { renderQrSvg } from "../util/matter-qr.ts";
import { clear, h } from "./dom.ts";

const PAIRING_MINUTES = 15;

export interface DevicesDeps {
    client: FabricClient;
    /** Whether the page has access to a server at all. */
    connected: boolean;
    /** With projects: what can be done with a device, instead of sending the last build. */
    actions?(node: FabricNode, idle: boolean): Node[];
    /** A device was made for a board that is being flashed. */
    provisioned?(node: number): Promise<void>;
    /** What the last build can send, if anything. */
    payload(kind: "logic" | "update"): Uint8Array | undefined;
    /** The device of the last build, and the firmware features its logic cannot run without. */
    built(): { name?: string; features: readonly string[] };
    note(text: string, level?: "warn" | "error"): void;
}

interface Card {
    status?: NodeStatus;
    error?: string;
    /** What is being asked of the device right now. */
    busy?: string;
    window?: PairingWindow;
}

export class DevicesTab {
    readonly #root: HTMLElement;
    readonly #deps: DevicesDeps;
    readonly #client: FabricClient;
    readonly #cards = new Map<number, Card>();
    /** Kept out of the rendering, which would take the focus and the text away. */
    readonly #code = h("input", { placeholder: "1234-567-8901 or MT:…", size: 24, "aria-label": "Pairing code" });
    readonly #name = h("input", { placeholder: "name (optional)", size: 16, "aria-label": "Device name" });
    #nodes: FabricNode[] = [];
    #problem: FabricError | undefined;
    #pairing = false;
    #visible = false;
    #timer: ReturnType<typeof setTimeout> | undefined;
    #shown = "";

    constructor(root: HTMLElement, deps: DevicesDeps) {
        this.#root = root;
        this.#deps = deps;
        this.#client = deps.client;
        this.render();
    }

    setVisible(visible: boolean) {
        this.#visible = visible;
        clearTimeout(this.#timer);
        if (visible) {
            void this.#poll();
        }
    }

    async #load() {
        this.#nodes = await this.#client.nodes();
    }

    /** What makes a board that is about to be flashed join by itself later, if the server is there to give it. */
    async provision(mac: string, name: string): Promise<Uint8Array | undefined> {
        if (!this.#deps.connected) {
            return undefined;
        }
        try {
            const made = await this.#client.provision(mac, name);
            await this.#deps.provisioned?.(made.id);
            return made.identity;
        } catch (err) {
            this.#deps.note(`"${name}" will not join the MatterForge fabric by itself: ${errorMessage(err)}`, "warn");
            return undefined;
        }
    }

    async #poll() {
        try {
            await this.#load();
            this.#problem = undefined;
        } catch (err) {
            this.#problem = err instanceof FabricError ? err : new FabricError("failed", errorMessage(err));
        }
        for (const node of this.#nodes) {
            const card = this.#card(node.id);
            if (node.joined && !card.status && !card.error && !card.busy && !this.#problem) {
                void this.#refresh(node);
            }
        }
        // Only for news: a button that is replaced while it is pressed gets no click
        if (this.#snapshot() !== this.#shown) {
            this.render();
        }
        this.#tick();
        if (this.#visible) {
            clearTimeout(this.#timer);
            this.#timer = setTimeout(() => void this.#poll(), this.#problem ? 5000 : 1000);
        }
    }

    #snapshot(): string {
        const sendable = [this.#deps.payload("logic"), this.#deps.payload("update")].map(p => p?.length);
        return JSON.stringify([this.#nodes, this.#problem?.message, sendable, this.#deps.built()]);
    }

    /** The countdown of open pairing windows. */
    #tick() {
        for (const [id, card] of this.#cards) {
            if (!card.window) {
                continue;
            }
            const left = Math.round((card.window.expiresAt - Date.now()) / 1000);
            if (left <= 0) {
                card.window = undefined;
                card.status = undefined; // another app may have joined
                this.render();
                continue;
            }
            const label = this.#root.querySelector(`[data-countdown="${id}"]`);
            if (label) {
                label.textContent = `${Math.floor(left / 60)}:${String(left % 60).padStart(2, "0")}`;
            }
        }
    }

    #card(id: number): Card {
        let card = this.#cards.get(id);
        if (!card) {
            this.#cards.set(id, (card = {}));
        }
        return card;
    }

    /** One thing at a time per device; the result or the error stays on its card. */
    async #run(node: FabricNode, busy: string, work: (card: Card) => Promise<void>) {
        const card = this.#card(node.id);
        if (card.busy) {
            return;
        }
        card.busy = busy;
        card.error = undefined;
        this.render();
        try {
            await work(card);
        } catch (err) {
            card.error = errorMessage(err);
            this.#deps.note(`${node.name}: ${card.error}`, "error");
        }
        card.busy = undefined;
        this.render();
    }

    #refresh(node: FabricNode) {
        return this.#run(node, "asking the device…", async card => {
            card.status = undefined;
            card.status = await this.#client.status(node.id);
        });
    }

    async #pair() {
        const code = this.#code.value.trim();
        if (!code || this.#pairing) {
            return;
        }
        this.#pairing = true;
        this.render();
        try {
            const node = await this.#client.pair(code, this.#name.value.trim());
            this.#deps.note(`"${node.name}" joined the MatterForge fabric`);
            this.#code.value = this.#name.value = "";
        } catch (err) {
            this.#deps.note(`pairing failed: ${errorMessage(err)}`, "error");
        }
        this.#pairing = false;
        void this.#poll();
    }

    #push(node: FabricNode, kind: "logic" | "update") {
        const payload = this.#deps.payload(kind);
        if (!payload) {
            return;
        }
        const { features } = this.#deps.built();
        const needs = kind === "logic" && features.length ? features.join(" and ") : undefined;
        if (needs && !confirm(`This logic needs firmware with ${needs}. Without it, the lights of "${node.name}" stop responding. Push only the logic?`)) {
            return;
        }
        void this.#run(node, "announcing the update…", async card => {
            await this.#client.push(node.id, payload);
            card.status = undefined; // another version soon
            await this.#load();
        });
    }

    /** Sends the last build, once it is there. */
    send(id: number) {
        const node = this.#nodes.find(n => n.id === id);
        if (node) {
            this.#push(node, "update");
        }
    }

    #remove(node: FabricNode) {
        if (!confirm(`Take "${node.name}" off the MatterForge fabric? It stays in its other apps.`)) {
            return;
        }
        void this.#run(node, "removing…", async () => {
            try {
                await this.#client.remove(node.id);
            } catch (err) {
                if (!confirm(`${errorMessage(err)}\n\nRemove it only from this list? Do that if the device no longer exists.`)) {
                    throw err;
                }
                await this.#client.remove(node.id, true);
            }
            this.#nodes = this.#nodes.filter(n => n.id !== node.id);
            this.#cards.delete(node.id);
        });
    }

    render() {
        this.#shown = this.#snapshot();
        const focused = document.activeElement;
        clear(this.#root, h("div", { class: "flash devices" }, this.#problem ? this.#renderProblem(this.#problem) : this.#renderDevices()));
        if (focused === this.#code || focused === this.#name) {
            (focused as HTMLInputElement).focus();
        }
        this.#tick();
    }

    #renderProblem(problem: FabricError) {
        if (problem.kind === "failed") {
            return h("div", { class: "diag errors" }, problem.message);
        }
        return [
            h("h2", null, "Devices on Matter"),
            h(
                "div",
                { class: "diag" },
                problem.kind === "locked"
                    ? "This page has no access yet: open the link that `matterforge serve` printed."
                    : "Updates over Matter, also for Thread devices, need a small server on your computer. Run `matterforge serve` and open the link it prints.",
            ),
            h("div", { class: "dim small" }, "Signing keys belong to the address of the page. If yours are on another one, export them there and import them in the Signing key tab."),
        ];
    }

    #renderDevices() {
        const built = this.#deps.built();
        const sendable = this.#deps.payload("logic") || this.#deps.payload("update");
        return [
            h("h2", null, this.#deps.actions ? "Add a board that runs already" : "Add a device"),
            h(
                "form",
                {
                    class: "row",
                    onsubmit: (ev: Event) => {
                        ev.preventDefault();
                        void this.#pair();
                    },
                },
                this.#code,
                this.#name,
                h("button", { class: "btn small", disabled: this.#pairing }, this.#pairing ? "Pairing…" : "Pair"),
            ),
            h("div", { class: "dim small" }, "Pair it with Home Assistant or Apple Home first. Then use “Share device” there and enter the code here."),
            h("h2", null, this.#deps.actions ? "On the MatterForge fabric" : "Devices"),
            this.#deps.actions ? null : h("div", { class: "dim small" }, sendable ? `Updates send the last build: "${built.name}".` : "Build first to send an update."),
            this.#nodes.map(node => this.#renderNode(node)),
            this.#nodes.length ? null : h("div", { class: "empty" }, "No devices yet."),
        ];
    }

    #forgetFlashed(node: FabricNode) {
        if (!confirm(`Stop waiting for "${node.name}"? The board keeps its membership until it is flashed again, and would join without being listed here.`)) {
            return;
        }
        void this.#run(node, "removing…", async () => {
            await this.#client.remove(node.id, true);
            this.#nodes = this.#nodes.filter(n => n.id !== node.id);
            this.#cards.delete(node.id);
        });
    }

    #renderFlashed(node: FabricNode) {
        return h(
            "div",
            { class: "device" },
            h("div", { class: "device-head" }, h("b", null, node.name), h("span", { class: "dim small mono" }, `#${node.id}`), h("span", { class: "badge run" }, "waiting to join")),
            h("div", { class: "small dim" }, "Pair it with Home Assistant or Apple Home. It then joins here by itself."),
            h("div", { class: "flash-actions" }, h("button", { class: "btn small ghost", onclick: () => this.#forgetFlashed(node) }, "Do not wait")),
        );
    }

    #renderNode(node: FabricNode) {
        if (!node.joined) {
            return this.#renderFlashed(node);
        }
        const card = this.#card(node.id);
        const updating = !!node.push && !node.push.final;
        const idle = !card.busy && !updating;
        const { status } = card;
        const failed = node.push?.state === "failed" || node.push?.state === "rolledBack";
        return h(
            "div",
            { class: "device" },
            h(
                "div",
                { class: "device-head" },
                h("b", null, node.name),
                h("span", { class: "dim small mono" }, `#${node.id}`),
                status ? h("span", { class: "badge ok" }, "reachable") : card.error ? h("span", { class: "badge bad" }, "problem") : null,
            ),
            status ? h("div", { class: "small" }, `version ${status.version} · also in: ${describeApps(status.apps)}`) : null,
            card.busy ? h("div", { class: "small dim" }, card.busy) : null,
            card.error ? h("div", { class: "diag errors" }, card.error) : null,
            node.push ? h("div", { class: failed ? "diag errors" : "small", role: "status" }, describePush(node.push)) : null,
            updating ? h("progress", { max: 100, value: node.push?.state === "downloading" ? Number(node.push.detail) : undefined }) : null,
            card.window ? this.#renderWindow(node, card, card.window) : null,
            h(
                "div",
                { class: "flash-actions" },
                this.#deps.actions?.(node, idle) ?? [
                    h("button", { class: "btn small", disabled: !idle || !this.#deps.payload("logic"), onclick: () => this.#push(node, "logic") }, "Push logic"),
                    h("button", { class: "btn small", disabled: !idle || !this.#deps.payload("update"), onclick: () => this.#push(node, "update") }, "Push firmware + logic"),
                ],
                card.window
                    ? null
                    : h(
                          "button",
                          {
                              class: "btn small",
                              disabled: !idle,
                              onclick: () =>
                                  void this.#run(node, "opening pairing…", async c => {
                                      c.window = await this.#client.openPairing(node.id, PAIRING_MINUTES);
                                  }),
                          },
                          "Open pairing",
                      ),
                h("button", { class: "btn small ghost", disabled: !idle, onclick: () => void this.#refresh(node) }, "Refresh"),
                h("button", { class: "btn small ghost", disabled: !idle, onclick: () => this.#remove(node) }, "Remove"),
            ),
        );
    }

    #renderWindow(node: FabricNode, card: Card, window: PairingWindow) {
        const qr = h("div", { class: "qr-box" });
        void renderQrSvg(window.qr).then(svg => {
            qr.innerHTML = svg;
        });
        return h(
            "div",
            { class: "qr-card" },
            qr,
            h(
                "div",
                { class: "qr-meta" },
                h("div", { class: "qr-manual" }, window.manualCode),
                h("div", { class: "small" }, "Add it in the other app within ", h("span", { class: "mono", dataset: { countdown: String(node.id) } }), "."),
                h(
                    "div",
                    { class: "flash-actions" },
                    h("button", { class: "btn small ghost", onclick: () => void copyText(window.manualCode) }, "Copy code"),
                    h(
                        "button",
                        {
                            class: "btn small ghost",
                            disabled: !!card.busy,
                            onclick: () =>
                                void this.#run(node, "closing pairing…", async c => {
                                    await this.#client.closePairing(node.id);
                                    c.window = undefined;
                                    c.status = undefined; // another app may have joined
                                }),
                        },
                        "Close pairing",
                    ),
                ),
            ),
        );
    }
}
