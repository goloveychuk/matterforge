/** Web only mode: everything in a worker of this tab. */

import type { TargetId } from "../targets.ts";
import { formatBytes } from "../util/format.ts";
import type { Built, ShowSteps, Step } from "./builder.ts";
import type { BuildRequest, WorkerMessage, WorkerRequest } from "./protocol.ts";

export interface WasmBuilderDeps {
    log(text: string): void;
    /** What is known of the SDK of a target. */
    sdk(target: TargetId, text: string): void;
}

export class WasmBuilder {
    readonly #worker: Worker;
    #nextId = 1;
    #running: { id: number; steps: Map<string, Step>; show: ShowSteps; resolve(built: Built): void; reject(err: Error): void } | undefined;

    constructor(deps: WasmBuilderDeps) {
        this.#worker = new Worker(new URL("./build.worker.ts", import.meta.url), { type: "module", name: "matterforge-build" });
        this.#worker.onmessage = (ev: MessageEvent<WorkerMessage>) => {
            const msg = ev.data;
            if (msg.type === "sdk") {
                deps.sdk(msg.target, `SDK ${msg.target} ${msg.bytes ? `${msg.state} (${formatBytes(msg.bytes)})` : "not packaged"}`);
                return;
            }
            if (msg.type === "log") {
                deps.log(msg.text);
                return;
            }
            const running = this.#running;
            if (!running || msg.id !== running.id) {
                return;
            }
            if (msg.type === "step") {
                running.steps.set(msg.step.step, msg.step);
                running.show([...running.steps.values()]);
                return;
            }
            this.#running = undefined;
            if (msg.type === "failed") {
                running.reject(new Error(msg.error));
                return;
            }
            running.resolve({
                id: msg.id,
                report: msg.report,
                totalMs: msg.totalMs,
                files: msg.files.map(({ name, offset, data }) => ({ name, offset, bytes: data.length, data: async () => data })),
            });
        };
        this.#worker.onerror = ev => {
            this.#running?.reject(new Error(`the build worker crashed: ${ev.message}`));
            this.#running = undefined;
        };
    }

    #send(request: WorkerRequest) {
        this.#worker.postMessage(request);
    }

    /** Loads the tools, and looks for the SDK in the cache. */
    warmUp(target: TargetId) {
        this.#send({ type: "warmup", target });
    }

    build(request: Omit<BuildRequest, "type" | "id">, show: ShowSteps): Promise<Built> {
        const id = this.#nextId++;
        return new Promise((resolve, reject) => {
            this.#running = { id, steps: new Map(), show, resolve, reject };
            this.#send({ type: "build", id, ...request });
        });
    }
}
