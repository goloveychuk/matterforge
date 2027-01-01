import assert from "node:assert/strict";
import { test } from "node:test";
import type { Step } from "../src/build/builder.ts";
import { ServerBuilder } from "../src/build/server-builder.ts";

/** Answers each question about the build with the next of `jobs`. */
function serverWith(jobs: object[]) {
    const asked: string[] = [];
    const builder = new ServerBuilder({
        call: async <T>(method: string, path: string) => {
            asked.push(`${method} ${path}`);
            return (method === "POST" ? { id: 7 } : jobs.shift()) as T;
        },
        bytes: async path => new TextEncoder().encode(path),
    });
    return { asked, builder };
}

const job = { id: 7, target: "esp32c6-wifi", error: null, warnings: [], report: null, files: [], totalMs: 5 };
const running: Step = { step: "link", status: "running" };

test("a build is followed until it is finished, and its files are fetched when needed", async t => {
    t.mock.timers.enable({ apis: ["setTimeout"] });
    const { asked, builder } = serverWith([
        { ...job, finished: false, steps: [running] },
        { ...job, finished: true, steps: [{ ...running, status: "done" }], report: {}, files: [{ name: "firmware.bin", bytes: 3, offset: 0x20000 }] },
    ]);
    const shown: string[] = [];
    const building = builder.build("lamp", {}, steps => void shown.push(steps[0].status));
    for (let i = 0; i < 20; i++) {
        await new Promise(resolve => setImmediate(resolve));
        t.mock.timers.tick(250);
    }
    const built = await building;
    assert.deepEqual(shown, ["running", "done"]);
    assert.deepEqual(asked, ["POST projects/lamp/build", "GET projects/lamp/build", "GET projects/lamp/build"]);
    assert.equal(new TextDecoder().decode(await built.files[0].data()), "projects/lamp/build/7/firmware.bin");
});

test("a failed build tells why, and a newer one is not taken for it", async () => {
    const failed = serverWith([{ ...job, finished: true, steps: [], error: "ld: no" }]);
    await assert.rejects(failed.builder.build("lamp", {}, () => {}), /ld: no/);
    const other = serverWith([{ ...job, id: 8, finished: true, steps: [] }]);
    await assert.rejects(other.builder.build("lamp", {}, () => {}), /another build/);
    assert.equal(await serverWith([null]).builder.last("lamp", () => {}), undefined);
});
