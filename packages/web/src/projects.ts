/** Device projects: on the server (crates/mf-cli/src/projects.rs) folders with a device.ts, which other editors can change too. */

import type { FabricClient } from "./ota/fabric.ts";
import type { KeyBackup, KeyServer, PublicKey } from "./storage/keys.ts";

export interface ProjectInfo {
    name: string;
    /** Unix time in ms. */
    modified: number;
    source: string;
    /** Devices of the fabric that run it. */
    nodes: number[];
}

export interface ProjectSource {
    name: string;
    source: string;
    revision: string;
    /** From before the radio in device.ts could be `thread-mtd`: gone after the next save. */
    target?: string | null;
}

/** Where projects are kept: a server, or this browser (browser-projects.ts). */
export interface ProjectStore {
    list(): Promise<ProjectInfo[]>;
    create(name: string, source: string): Promise<ProjectSource>;
    read(name: string): Promise<ProjectSource>;
    write(name: string, source: string, revision: string): Promise<{ revision: string; conflict?: undefined } | { conflict: ProjectSource }>;
    remove(name: string): Promise<unknown>;
    /** The device `node` runs the project. */
    link(name: string, node: number): Promise<unknown>;
}

export class ProjectsClient implements ProjectStore, KeyServer {
    readonly #server: FabricClient;

    constructor(server: FabricClient) {
        this.#server = server;
    }

    #call<T>(method: string, path: string, body?: unknown): Promise<T> {
        return this.#server.call<T>(method, `projects${path}`, body === undefined ? undefined : JSON.stringify(body));
    }

    list = () => this.#call<ProjectInfo[]>("GET", "");
    create = (name: string, source: string) => this.#call<ProjectSource>("POST", "", { name, source });
    read = (name: string) => this.#call<ProjectSource>("GET", `/${name}`);
    write = (name: string, source: string, revision: string) =>
        this.#call<{ revision: string; conflict?: undefined } | { conflict: ProjectSource }>("PUT", `/${name}`, { source, revision });
    /** The server keeps the folder in .trash. */
    remove = (name: string) => this.#call<unknown>("DELETE", `/${name}`);
    link = (name: string, node: number) => this.#call<unknown>("PUT", `/${name}/nodes/${node}`);

    loadKey = (name: string) => this.#call<PublicKey>("GET", `/${name}/key`);
    backupKey = (name: string) => this.#call<KeyBackup>("GET", `/${name}/key/backup`);
    saveKey = (name: string, key: Partial<KeyBackup>) => this.#call<PublicKey>("PUT", `/${name}/key`, key);
    newKey = (name: string) => this.#call<PublicKey>("POST", `/${name}/key`);
}

/** Letters, digits and dashes for a folder: "Küche Lamp" → "kuche-lamp". */
export function projectName(title: string): string {
    return title
        .normalize("NFKD")
        .replace(/[\u0300-\u036f]/g, "")
        .toLowerCase()
        .replace(/[^a-z0-9]+/g, "-")
        .replace(/^-+|-+$/g, "")
        .slice(0, 64);
}

const SAVE_AFTER_MS = 600;
const LOOK_EVERY_MS = 3000;

export interface OpenProjectDeps {
    getSource(): string;
    /** In one step, so that undo brings the old text back. */
    setSource(source: string): void;
    /** The file was changed elsewhere, and here too. */
    keepMine(name: string): boolean | Promise<boolean>;
    state(text: string, bad?: boolean): void;
}

/** Keeps the editor and the file the same, whichever changes. */
export class OpenProject {
    readonly name: string;
    readonly #client: Pick<ProjectStore, "read" | "write">;
    readonly #deps: OpenProjectDeps;
    #saved: string;
    #revision: string;
    #timer: ReturnType<typeof setTimeout> | undefined;
    #working: Promise<void> | undefined;
    #closed = false;

    constructor(client: Pick<ProjectStore, "read" | "write">, project: ProjectSource, deps: OpenProjectDeps) {
        this.#client = client;
        this.#deps = deps;
        this.name = project.name;
        this.#saved = project.source;
        this.#revision = project.revision;
        deps.setSource(project.source);
        deps.state("saved");
        this.#next(LOOK_EVERY_MS);
    }

    get #dirty(): boolean {
        return this.#deps.getSource() !== this.#saved;
    }

    /** The text in the editor changed. */
    edited() {
        if (!this.#closed && this.#dirty) {
            this.#deps.state("editing…");
            this.#next(SAVE_AFTER_MS);
        }
    }

    /** Saves what is not saved yet. Rejects if that fails. */
    async flush(): Promise<void> {
        await this.#working?.catch(() => undefined);
        if (this.#dirty) {
            await this.#run(() => this.#save());
        }
    }

    /** Stops without saving, for a project that was deleted. */
    discard() {
        this.#closed = true;
        clearTimeout(this.#timer);
    }

    async close(): Promise<void> {
        clearTimeout(this.#timer);
        try {
            await this.flush();
        } finally {
            this.#closed = true;
            clearTimeout(this.#timer);
        }
    }

    #next(ms: number) {
        clearTimeout(this.#timer);
        if (!this.#closed) {
            this.#timer = setTimeout(() => void this.#run(() => (this.#dirty ? this.#save() : this.#look())).catch(() => undefined), ms);
        }
    }

    async #run(work: () => Promise<void>): Promise<void> {
        await this.#working?.catch(() => undefined);
        const working = work();
        this.#working = working;
        try {
            await working;
        } catch (err) {
            this.#deps.state(`not saved: ${err instanceof Error ? err.message : String(err)}`, true);
            throw err;
        } finally {
            this.#working = undefined;
            this.#next(this.#dirty ? SAVE_AFTER_MS : LOOK_EVERY_MS);
        }
    }

    async #save(): Promise<void> {
        const source = this.#deps.getSource();
        let answer = await this.#client.write(this.name, source, this.#revision);
        if (answer.conflict) {
            const theirs = answer.conflict;
            if (!(await this.#deps.keepMine(this.name))) {
                this.#take(theirs);
                return;
            }
            answer = await this.#client.write(this.name, source, theirs.revision);
            if (answer.conflict) {
                throw new Error("device.ts keeps changing");
            }
        }
        this.#saved = source;
        this.#revision = answer.revision;
        this.#deps.state(this.#dirty ? "editing…" : "saved");
    }

    async #look(): Promise<void> {
        const now = await this.#client.read(this.name);
        if (this.#closed) {
            return;
        }
        // An edit during the request is saved next, and that finds the conflict
        if (now.revision !== this.#revision && !this.#dirty) {
            this.#take(now);
        } else if (!this.#dirty) {
            this.#deps.state("saved");
        }
    }

    #take(project: ProjectSource) {
        this.#saved = project.source;
        this.#revision = project.revision;
        this.#deps.setSource(project.source);
        this.#deps.state("loaded the change from elsewhere");
    }
}
