import assert from "node:assert/strict";
import { test } from "node:test";
import { boards } from "../../sdk/src/boards.ts";
import { chipLabel, targetFor, TARGETS } from "../src/targets.ts";

test("targets: the four ESP32-H2 SDKs are Thread-only and labelled ESP32-H2", () => {
    const h2Targets = TARGETS.filter(t => t.chip === "esp32h2");
    assert.deepEqual(
        h2Targets.map(t => t.id),
        ["esp32h2-thread", "esp32h2-thread-mtd", "esp32h2-thread-debug", "esp32h2-thread-mtd-debug"],
    );
    assert.ok(h2Targets.every(t => t.radio.startsWith("thread") && t.label.startsWith("ESP32-H2 · Thread")));
    assert.equal(chipLabel("esp32c6"), "ESP32-C6");
});

test("the board and radio in device.ts name the SDK, and debug is only a flavour of it", () => {
    const mtd = { board: "esp32h2-devkit", radio: "thread-mtd" } as const;
    assert.equal(targetFor(mtd).id, "esp32h2-thread-mtd");
    assert.equal(targetFor(mtd, true).id, "esp32h2-thread-mtd-debug");
    const all = Object.values(boards).flatMap(({ id, radios }) => radios.flatMap(radio => [false, true].map(debug => targetFor({ board: id, radio }, debug))));
    assert.deepEqual(new Set(all), new Set(TARGETS), "every board has firmware for its radios");
});
