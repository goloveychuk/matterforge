/** The start page with a server that keeps projects: every device.ts, and what its devices run. */

import { projectName, type ProjectInfo, type ProjectsClient } from "../projects.ts";
import { targetById, TARGETS } from "../targets.ts";
import { TEMPLATES } from "../templates/index.ts";
import { errorMessage } from "../util/format.ts";
import { clear, h } from "./dom.ts";

export interface HomeDeps {
    open(name: string): void;
    /** The list changed. */
    changed(projects: readonly ProjectInfo[]): void;
    note(text: string, level?: "warn" | "error"): void;
}

export class Home {
    readonly #root: HTMLElement;
    readonly #client: ProjectsClient;
    readonly #deps: HomeDeps;
    readonly #title = h("input", { placeholder: "Kitchen lamp", size: 20, "aria-label": "Name of the new device", required: true });
    readonly #template = h("select", { "aria-label": "Template" }, TEMPLATES.map(t => h("option", { value: t.id, title: t.description }, t.title)));
    projects: readonly ProjectInfo[] = [];
    #error = "";

    constructor(root: HTMLElement, client: ProjectsClient, deps: HomeDeps) {
        this.#root = root;
        this.#client = client;
        this.#deps = deps;
        this.#render();
    }

    async refresh(): Promise<void> {
        try {
            this.projects = await this.#client.list();
            this.#error = "";
            this.#deps.changed(this.projects);
        } catch (err) {
            this.#error = errorMessage(err);
        }
        this.#render();
    }

    async #create() {
        const title = this.#title.value.trim();
        const name = projectName(title);
        const template = TEMPLATES.find(t => t.id === this.#template.value) ?? TEMPLATES[0];
        if (!name) {
            return;
        }
        // The name in the source is what Home Assistant and Apple Home show
        const source = template.source.replace(/(defineDevice\(\s*\{\s*name:\s*)"[^"\n]*"/, (_, head: string) => `${head}${JSON.stringify(title)}`);
        try {
            await this.#client.create(name, source, template.target);
        } catch (err) {
            this.#error = errorMessage(err);
            this.#render();
            return;
        }
        this.#title.value = "";
        await this.refresh();
        this.#deps.open(name);
    }

    async #remove(project: ProjectInfo) {
        if (!confirm(`Delete "${project.name}"? Its folder, with the signing key, moves to .trash on the server. Devices that run it keep working, but take no more updates without it.`)) {
            return;
        }
        try {
            await this.#client.remove(project.name);
        } catch (err) {
            this.#deps.note(errorMessage(err), "error");
        }
        await this.refresh();
    }

    #render() {
        const typing = document.activeElement === this.#title;
        clear(
            this.#root,
            h("h2", null, "Your devices"),
            this.#error ? h("div", { class: "diag errors", role: "alert" }, this.#error) : null,
            this.projects.map(project => {
                const known = TARGETS.some(t => t.id === project.target);
                const count = project.nodes.length;
                return h(
                    "div",
                    { class: "device" },
                    h(
                        "div",
                        { class: "device-head" },
                        h("button", { class: "link", onclick: () => this.#deps.open(project.name) }, project.name),
                        known ? h("span", { class: "badge" }, targetById(project.target!).label) : null,
                        h("span", { class: "dim small" }, count ? `on ${count} ${count === 1 ? "board" : "boards"}` : "not on a board yet"),
                    ),
                    h("div", { class: "small dim" }, `edited ${new Date(project.modified).toLocaleString()}`),
                    h(
                        "div",
                        { class: "flash-actions" },
                        h("button", { class: "btn small primary", onclick: () => this.#deps.open(project.name) }, "Edit"),
                        h("button", { class: "btn small ghost", onclick: () => void this.#remove(project) }, "Delete"),
                    ),
                );
            }),
            this.projects.length || this.#error ? null : h("div", { class: "empty" }, "No devices yet: create the first one below."),
            h("h2", null, "New device"),
            h(
                "form",
                {
                    class: "row",
                    onsubmit: (ev: Event) => {
                        ev.preventDefault();
                        void this.#create();
                    },
                },
                this.#title,
                this.#template,
                h("button", { class: "btn small" }, "Create"),
            ),
        );
        if (typing) {
            this.#title.focus();
        }
    }
}
