import assert from "node:assert/strict";
import { test } from "node:test";
import { requireFirmwareFeatures } from "../src/ota/lan-push.ts";
import type { BrowserSupport } from "../src/serial/compat.ts";

const support = { onLocalhost: true, localNetworkAccess: false } as BrowserSupport;

/** Runs the check against a device that answers `GET /api/status` with `status`; returns the URLs it asked for. */
async function check(t: { mock: typeof import("node:test").mock }, needed: Parameters<typeof requireFirmwareFeatures>[1], status: () => Response) {
    const fetched: string[] = [];
    t.mock.method(globalThis, "fetch", async (url: URL) => {
        fetched.push(url.href);
        return status();
    });
    await requireFirmwareFeatures("10.0.0.7", needed, support);
    return fetched;
}

test("logic goes only to firmware that reports the features it needs", async t => {
    const status = (body: object) => () => Response.json({ chip: "esp32c6", ...body });
    assert.deepEqual(await check(t, ["light_link"], status({ features: ["light_link", "ac_dimmer"] })), ["http://10.0.0.7/api/status"]);
    // Older firmware does not report features at all
    await assert.rejects(check(t, ["light_link", "ac_dimmer"], status({})), /firmware lacks light_link and ac_dimmer.*use "Push firmware \+ logic"/);
    await assert.rejects(check(t, ["light_link", "ac_dimmer"], status({ features: ["light_link"] })), /firmware lacks ac_dimmer,/);
});

test("a device that does not answer blocks only logic that needs a feature", async t => {
    const failing = () => new Response("", { status: 500 });
    await assert.rejects(check(t, ["light_link"], failing), /cannot tell whether .* has light_link.*HTTP 500.*try again, or use "Push firmware \+ logic"/);
    assert.deepEqual(await check(t, [], failing), [], "no request at all");
});
