import assert from "node:assert/strict";
import { test } from "node:test";
import { chipLabel, TARGETS } from "../src/targets.ts";

test("targets: the four ESP32-H2 SDKs are Thread-only and labelled ESP32-H2", () => {
    const h2Targets = TARGETS.filter(t => t.chip === "esp32h2");
    assert.deepEqual(
        h2Targets.map(t => t.id),
        ["esp32h2-thread", "esp32h2-thread-mtd", "esp32h2-thread-debug", "esp32h2-thread-mtd-debug"],
    );
    assert.ok(h2Targets.every(t => t.radio === "thread" && t.label.startsWith("ESP32-H2 · Thread")));
    assert.equal(chipLabel("esp32c6"), "ESP32-C6");
});
