/** Server mode: crates/mf-cli/src/builds.rs builds, and this follows. A build goes on when the page is closed. */

import type { FabricClient, NodeId } from "../ota/fabric.ts";
import { fromHex } from "../util/format.ts";
import type { BuildReport, Built, ShowSteps, Step } from "./builder.ts";

const ASK_EVERY_MS = 250;

interface Job {
    id: number;
    target: string;
    finished: boolean;
    error: string | null;
    steps: Step[];
    warnings: string[];
    report: BuildReport | null;
    files: { name: string; bytes: number; offset?: number }[];
    totalMs: number;
}

export class ServerBuilder {
    readonly #server: Pick<FabricClient, "call" | "bytes">;

    constructor(server: Pick<FabricClient, "call" | "bytes">) {
        this.#server = server;
    }

    /** Builds the saved files of a project. `debug`: with verbose logs. `node`: a device that gets the result as an update. */
    async build(project: string, options: { debug?: boolean; node?: NodeId }, show: ShowSteps): Promise<Built> {
        const { id } = await this.#server.call<{ id: number }>("POST", `projects/${project}/build`, JSON.stringify(options));
        return this.#follow(project, id, show);
    }

    /** The last build, which may still be running. */
    async last(project: string, show: ShowSteps): Promise<Built | undefined> {
        const job = await this.#job(project);
        return job ? this.#follow(project, job.id, show) : undefined;
    }

    /** Makes a board a device of the fabric, and returns the factory data that only this board gets. Not in Home Assistant. */
    async prepareBoard(project: string, built: Built, mac: string): Promise<{ node: number; fctry: Uint8Array } | undefined> {
        const made = await this.#server.call<{ node: number; fctry: string } | { node: null }>("POST", `projects/${project}/flash`, JSON.stringify({ build: built.id, mac }));
        return made.node === null ? undefined : { node: made.node, fctry: fromHex(made.fctry) };
    }

    /** A board has the build now: its next update can be a delta. */
    async flashed(project: string, built: Built, node?: number): Promise<void> {
        await this.#server.call("POST", `projects/${project}/flashed`, JSON.stringify({ build: built.id, node }));
    }

    #job(project: string): Promise<Job | null> {
        return this.#server.call<Job | null>("GET", `projects/${project}/build`);
    }

    async #follow(project: string, id: number, show: ShowSteps): Promise<Built> {
        for (;;) {
            const job = await this.#job(project);
            if (job?.id !== id) {
                throw new Error("the server has started another build of this device");
            }
            show(job.steps);
            if (job.finished) {
                if (job.error !== null || !job.report) {
                    throw new Error(job.error ?? "the build has no result");
                }
                return {
                    id,
                    report: job.report,
                    totalMs: job.totalMs,
                    files: job.files.map(file => ({ ...file, data: () => this.#server.bytes(`projects/${project}/build/${id}/${file.name}`) })),
                };
            }
            await new Promise(resolve => setTimeout(resolve, ASK_EVERY_MS));
        }
    }
}
