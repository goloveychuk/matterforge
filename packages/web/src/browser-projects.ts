/** Projects in the localStorage of this browser, for the public site and a server that keeps none. */

import { adoptTarget } from "./device-config.ts";
import type { ProjectInfo, ProjectSource, ProjectStore } from "./projects.ts";
import type { DeviceTemplate } from "./templates/index.ts";

interface Saved {
    source: string;
    modified: number;
    nodes: number[];
}

/** One entry for each project, so that two tabs with different ones never write over each other. */
const PROJECT = "matterforge.project.";
const OLD_SOURCE = "matterforge.source.";
const OLD_TARGET = "matterforge.target";
const OLD_TEMPLATE = "matterforge.template";

export class BrowserProjects implements ProjectStore {
    readonly #storage: Storage;

    constructor(storage: Storage, templates: readonly Pick<DeviceTemplate, "id" | "source">[]) {
        this.#storage = storage;
        this.#adoptTemplates(templates);
    }

    #load(name: string): Saved | undefined {
        const saved = this.#storage.getItem(PROJECT + name);
        return saved === null ? undefined : (JSON.parse(saved) as Saved);
    }

    #save(name: string, project: Saved) {
        this.#storage.setItem(PROJECT + name, JSON.stringify(project));
    }

    #find(name: string): Saved {
        const project = this.#load(name);
        if (!project) {
            throw new Error(`there is no device "${name}" in this browser`);
        }
        return project;
    }

    #all(): ProjectInfo[] {
        const names = Array.from({ length: this.#storage.length }, (_, i) => this.#storage.key(i) ?? "").filter(key => key.startsWith(PROJECT));
        return names
            .map(key => ({ name: key.slice(PROJECT.length), ...this.#find(key.slice(PROJECT.length)) }))
            .sort((a, b) => a.name.localeCompare(b.name));
    }

    /** There were no projects here before, but one source for each template. An old tab that is still open can make them again. */
    #adoptTemplates(templates: readonly Pick<DeviceTemplate, "id" | "source">[]) {
        const target = this.#storage.getItem(OLD_TARGET);
        const shown = this.#storage.getItem(OLD_TEMPLATE);
        for (const template of templates) {
            const source = this.#storage.getItem(OLD_SOURCE + template.id);
            if (source === null) {
                continue;
            }
            // The target was the one of the template, until another was picked for it
            const adopted = adoptTarget(source, template.id === shown ? target : template.id === "thread-temp" ? "esp32c6-thread-mtd" : null);
            if (source !== template.source && adopted !== template.source && !this.#all().some(p => p.source === adopted)) {
                let name = template.id;
                for (let i = 2; this.#load(name); i++) {
                    name = `${template.id}-${i}`;
                }
                this.#save(name, { source: adopted, modified: Date.now(), nodes: [] });
            }
            this.#storage.removeItem(OLD_SOURCE + template.id);
        }
        this.#storage.removeItem(OLD_TARGET);
        this.#storage.removeItem(OLD_TEMPLATE);
    }

    async list(): Promise<ProjectInfo[]> {
        return this.#all();
    }

    async create(name: string, source: string): Promise<ProjectSource> {
        if (this.#load(name)) {
            throw new Error(`there is a device "${name}" already`);
        }
        this.#save(name, { source, modified: Date.now(), nodes: [] });
        return this.read(name);
    }

    async read(name: string): Promise<ProjectSource> {
        const { source } = this.#find(name);
        return { name, source, revision: source };
    }

    async write(name: string, source: string, revision: string) {
        const saved = this.#find(name);
        if (saved.source !== revision && saved.source !== source) {
            return { conflict: { name, source: saved.source, revision: saved.source } };
        }
        this.#save(name, { ...saved, source, modified: Date.now() });
        return { revision: source };
    }

    async remove(name: string): Promise<void> {
        this.#storage.removeItem(PROJECT + name);
    }

    async link(name: string, node: number): Promise<void> {
        this.#find(name);
        for (const { name: other, ...project } of this.#all()) {
            const nodes = project.nodes.filter(n => n !== node);
            if (other === name || nodes.length !== project.nodes.length) {
                this.#save(other, { ...project, nodes: other === name ? [...nodes, node] : nodes });
            }
        }
    }
}
