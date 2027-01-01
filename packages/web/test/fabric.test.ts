import assert from "node:assert/strict";
import { test } from "node:test";
import { describeApps, FabricClient, FabricError, tokenFromHash } from "../src/ota/fabric.ts";

const TOKEN = "0123456789abcdef0123456789abcdef";

test("the token comes only from the link of the server", () => {
    assert.equal(tokenFromHash(`#token=${TOKEN}`), TOKEN);
    assert.equal(tokenFromHash("#token=<script>"), undefined);
    assert.equal(tokenFromHash(""), undefined);
});

test("a missing server, a missing token and a failed request are told apart", async t => {
    const kindOf = async (answer: () => Response | Promise<Response>) => {
        t.mock.method(globalThis, "fetch", async () => answer());
        const err = await new FabricClient(TOKEN).nodes().then(
            () => assert.fail("should fail"),
            (e: unknown) => e,
        );
        assert.ok(err instanceof FabricError);
        return [err.kind, err.message];
    };
    const offline = "the MatterForge server is not running";
    // GitHub Pages, and a page that a static host serves for every path
    assert.deepEqual(await kindOf(() => new Response("<html>", { status: 404, headers: { "Content-Type": "text/html" } })), ["offline", offline]);
    assert.deepEqual(await kindOf(() => new Response("<html>", { headers: { "Content-Type": "text/html" } })), ["offline", offline]);
    assert.equal((await kindOf(() => Promise.reject(new TypeError("refused"))))[0], "offline");
    assert.equal((await kindOf(() => Response.json({ error: "no" }, { status: 401 })))[0], "locked");
    assert.deepEqual(await kindOf(() => Response.json({ error: "it does not answer" }, { status: 502 })), ["failed", "it does not answer"]);
});

test("apps without a known vendor are named by their label or number", () => {
    const app = { vendor: null, vendorId: 0xfff1, label: "", ours: false };
    assert.equal(describeApps([{ ...app, ours: true }]), "no other app");
    assert.equal(describeApps([app, { ...app, label: "Lab" }, { ...app, vendor: "Home Assistant" }]), "vendor 0xfff1, Lab, Home Assistant");
});
