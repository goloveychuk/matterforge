/**
 * Main-thread handle on the DSL worker: one evaluation at a time (the latest source wins), a hard timeout that
 * terminates runaway `device.ts` code, and periodic recycling (each evaluation leaves an ES module record behind).
 */

import type { EvalResult } from "./evaluate.ts";

const TIMEOUT_MS = 4000;
const RECYCLE_AFTER = 150;

export class DslEvaluator {
    #worker: Worker | undefined;
    #runs = 0;
    #nextId = 1;
    #pending: { id: number; resolve: (r: EvalResult) => void; timer: ReturnType<typeof setTimeout> } | undefined;

    #spawn(): Worker {
        const worker = new Worker(new URL("./dsl.worker.ts", import.meta.url), { type: "module", name: "matterforge-dsl" });
        worker.onmessage = (ev: MessageEvent<{ id: number; result: EvalResult }>) => {
            const pending = this.#pending;
            if (pending && pending.id === ev.data.id) {
                clearTimeout(pending.timer);
                this.#pending = undefined;
                pending.resolve(ev.data.result);
            }
        };
        worker.onerror = ev => {
            this.#fail(`DSL worker crashed: ${ev.message}`);
        };
        return worker;
    }

    #fail(message: string) {
        const pending = this.#pending;
        this.#pending = undefined;
        this.#worker?.terminate();
        this.#worker = undefined;
        if (pending) {
            clearTimeout(pending.timer);
            pending.resolve({ ok: false, diagnostics: [{ severity: "error", message }], ms: 0 });
        }
    }

    stop() {
        this.#worker?.terminate();
        this.#worker = undefined;
    }

    evaluate(source: string): Promise<EvalResult> {
        if (this.#pending) {
            // superseded: restart the worker rather than queueing stale work
            this.#fail("superseded by a newer edit");
        }
        if (!this.#worker || this.#runs >= RECYCLE_AFTER) {
            this.#worker?.terminate();
            this.#worker = this.#spawn();
            this.#runs = 0;
        }
        this.#runs++;
        const id = this.#nextId++;
        return new Promise(resolve => {
            const timer = setTimeout(
                () => this.#fail(`device.ts did not finish within ${TIMEOUT_MS / 1000} s (infinite loop in defineDevice?)`),
                TIMEOUT_MS,
            );
            this.#pending = { id, resolve, timer };
            this.#worker!.postMessage({ id, source });
        });
    }
}
