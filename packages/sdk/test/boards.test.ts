import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { boards, defineDevice, getBuildWarnings, MatterForgeError, type DeviceBuilder } from "../src/index.ts";

function lamp(dev: DeviceBuilder) {
    dev.matter.onOffLight({ id: "lamp" });
}

describe("ESP32-H2-DevKitM-1", () => {
    const h2 = boards.esp32h2_devkit;

    it("is a 4 MB Thread-only esp32h2 board whose id selects the chip", () => {
        assert.equal(h2.chip, "esp32h2");
        assert.equal(h2.flashSizeMb, 4);
        assert.deepEqual(h2.radios, ["thread", "thread-mtd"]);
        assert.deepEqual(boards.esp32c6_devkit.radios, ["wifi", "thread", "thread-mtd"]);
        assert.deepEqual(boards.esp32c3_devkit.radios, ["wifi"]);
        assert.equal(h2.id.split("-")[0], "esp32h2", "matterforge build derives the chip from the board id prefix");
    });

    it("defaults the radio to the board's first one instead of wifi", () => {
        const ir = defineDevice({ name: "h2-default", board: h2 }, lamp);
        assert.equal(ir.radio, "thread");
        assert.equal(ir.board, "esp32h2-devkit");
        assert.equal(defineDevice({ name: "c6-default", board: boards.esp32c6_devkit }, lamp).radio, "wifi");
    });

    it("rejects the wifi radio", () => {
        assert.throws(
            () => defineDevice({ name: "h2-wifi", board: h2, radio: "wifi" as never }, lamp),
            (err: unknown) => err instanceof MatterForgeError && /ESP32-H2-DevKitM-1 has no wifi radio \(supported: thread, thread-mtd\)/.test(err.message),
        );
    });

    it("keeps thread-mtd in the IR on C6/H2 and rejects it on C3", () => {
        for (const board of [boards.esp32c6_devkit, h2]) {
            assert.equal(defineDevice({ name: "mtd", board, radio: "thread-mtd" }, lamp).radio, "thread-mtd");
        }
        assert.throws(
            () => defineDevice({ name: "c3-mtd", board: boards.esp32c3_devkit, radio: "thread-mtd" as never }, lamp),
            /has no thread-mtd radio \(supported: wifi\)/,
        );
    });

    it("keeps flash, unbonded and crystal pins out of the usable GPIOs", () => {
        for (const pin of [6, 7, 13, 14, 15, 16, 17, 18, 19, 20, 21]) {
            assert.ok(!(h2.gpio as readonly number[]).includes(pin), `GPIO${pin}`);
            assert.ok(pin in h2.reserved, `GPIO${pin} reserved`);
        }
        assert.throws(() => defineDevice({ name: "h2-flash-pin", board: h2 }, dev => void dev.gpioOut({ pin: 16 as never })), /GPIO16/);
        assert.deepEqual(h2.adc, [1, 2, 3, 4, 5]);
        assert.ok(h2.adc.every(pin => (h2.gpio as readonly number[]).includes(pin)));
    });

    it("warns on strapping pins", () => {
        const ir = defineDevice({ name: "h2-strapping", board: h2 }, dev => {
            dev.gpioOut({ pin: 8 });
            dev.gpioIn({ pin: 9 });
            dev.matter.onOffLight({ id: "lamp" });
        });
        const warnings = getBuildWarnings(ir).join("\n");
        assert.match(warnings, /GPIO8/);
        assert.match(warnings, /GPIO9/);
    });
});
