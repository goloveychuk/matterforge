import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { test, type TestContext } from "node:test";
import { gzipSync } from "node:zlib";
import { downloadArchive } from "../src/worker/sdk-download.ts";

const archive = gzipSync("an SDK");
const pin = {
    target: "esp32c6-thread",
    file: "esp32c6-thread.tar.gz",
    bytes: archive.length,
    sha256: createHash("sha256").update(archive).digest("hex"),
    archiveRoot: "esp32c6-thread/",
};

function serve(t: TestContext, body: BodyInit, init?: ResponseInit) {
    t.mock.method(globalThis, "fetch", async () => new Response(body, init));
    return downloadArchive(pin, () => {});
}

test("only the SDK that the page was built with is taken", async t => {
    assert.deepEqual(Buffer.from(await serve(t, archive)), archive);

    const other = Uint8Array.from(archive);
    other[other.length - 1] ^= 1;
    await assert.rejects(serve(t, other), /not the SDK that this page was built with/);
    await assert.rejects(serve(t, archive.subarray(1)), /not the SDK/);
    await assert.rejects(serve(t, Buffer.concat([archive, archive])), /larger than the SDK/);
    // Unpacked on the way by a proxy
    await assert.rejects(serve(t, "an SDK"), /not the SDK/);
});

test("the reason of a server is shown", async t => {
    await assert.rejects(serve(t, "github.com does not answer", { status: 502, headers: { "Content-Type": "text/plain" } }), /: github.com does not answer$/);
    await assert.rejects(serve(t, "<html>", { status: 404, headers: { "Content-Type": "text/html" } }), /: HTTP 404$/);
});
