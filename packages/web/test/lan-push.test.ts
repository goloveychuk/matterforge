import assert from "node:assert/strict";
import { test } from "node:test";
import { updateDevice, type DeltaSource } from "../src/ota/lan-push.ts";
import type { BrowserSupport } from "../src/serial/compat.ts";

const support = { onLocalhost: true, localNetworkAccess: false } as BrowserSupport;
const update = new Uint8Array(1000).fill(1);
const delta = new Uint8Array(10).fill(2);
const source: DeltaSource = { recall: async id => (id === "known" ? new Uint8Array(5) : undefined), make: () => delta };

/** Updates a device that answers like this; returns the sizes of what it was sent. */
async function send(t: { mock: typeof import("node:test").mock }, statuses: object[], answers: Response[], from: DeltaSource | undefined = source) {
    const sent: number[] = [];
    t.mock.method(globalThis, "fetch", async (url: URL, init: RequestInit) => {
        if (init.method === "GET") {
            return Response.json(statuses.length > 1 ? statuses.shift() : statuses[0]);
        }
        assert.equal(url.pathname, "/api/ota");
        sent.push((init.body as Uint8Array).length);
        return answers.shift();
    });
    const result = await updateDevice("10.0.0.7", update, from, support, () => undefined, 1).then(
        () => "ok",
        (err: Error) => err.message,
    );
    return { sent, result };
}
const ok = () => Response.json({ ok: true });
const refused = (status: number) => Response.json({ error: "no" }, { status });

test("a device gets a delta if its firmware is known here, else the whole update", async t => {
    assert.deepEqual(await send(t, [{ firmware_id: "known" }], [ok()]), { sent: [10], result: "ok" });
    assert.deepEqual(await send(t, [{ firmware_id: "other" }], [ok()]), { sent: [1000], result: "ok" });
    assert.deepEqual(await send(t, [{}], [ok()]), { sent: [1000], result: "ok" }, "firmware from before deltas");
    assert.deepEqual(await send(t, [{ firmware_id: "known" }], [ok()], { ...source, make: () => update }), { sent: [1000], result: "ok" });
});

test("only a refused delta is followed by the whole update", async t => {
    assert.deepEqual(await send(t, [{ firmware_id: "known" }], [refused(400), ok()]), { sent: [10, 1000], result: "ok" });
    const busy = await send(t, [{ firmware_id: "known" }], [refused(409)]);
    assert.deepEqual(busy.sent, [10]);
    assert.match(busy.result, /HTTP 409/);
});

test("the trial of the last update is waited for", async t => {
    const statuses = [{ firmware_id: "known", firmware_state: "PendingVerify" }, { firmware_id: "known", firmware_state: "PendingVerify" }, { firmware_id: "known", firmware_state: "Valid" }];
    assert.deepEqual(await send(t, statuses, [ok()]), { sent: [10], result: "ok" });
    assert.equal(statuses.length, 1);
});
