import assert from "node:assert/strict";
import { describe, it } from "node:test";
import bme280Main from "@matterforge/driver-bme280/device";
import { loadDevice } from "../src/node.ts";
import { simulate } from "../src/sim.ts";
import type { DeviceBuildIR } from "../src/ir.ts";

const { ir, warnings } = await loadDevice(new URL("../../../examples/living-room/device.ts", import.meta.url).pathname);

/** Key order of each object in the DESIGN.md §2.4 example. */
const TOP_KEYS = ["schemaVersion", "name", "displayName", "board", "radio", "bridge", "buses", "endpoints", "deviceModules", "lambdas"];
const ENDPOINT_KEYS = ["localId", "slug", "name", "deviceTypeId", "deviceTypeName", "clusters", "clusterIds", "features"];
const MODULE_KEYS = ["id", "specifier", "resolvedPath", "config"];
const LAMBDA_KEYS = ["handlerId", "sourceId", "sourceKind", "param", "env", "source"];
const BUS_KEYS: Record<string, string[]> = {
    i2c: ["id", "kind", "sda", "scl", "freqHz", "clockStretchMs"],
    gpio_in: ["id", "kind", "pin", "pull", "debounceMs", "inverted"],
    gpio_out: ["id", "kind", "pin", "inverted", "openDrain", "initialLevel"],
    rmt_led: ["id", "kind", "pin", "ledCount", "chipset", "colorOrder"],
};

function assertSequentialIds(items: { [key: string]: unknown }[], key: string) {
    assert.deepEqual(
        items.map(item => item[key]),
        items.map((_, i) => i + 1),
        `${key} must be 1-based and sequential`,
    );
}

describe("examples/living-room/device.ts", () => {
    it("evaluates to the DESIGN.md §2.4 DeviceBuildIR shape", () => {
        assert.deepEqual(JSON.parse(JSON.stringify(ir)), ir, "IR must be plain JSON");
        assert.deepEqual(Object.keys(ir), TOP_KEYS);
        assert.equal(ir.schemaVersion, 1);
        assert.equal(ir.name, "living-room");
        assert.equal(ir.displayName, "Living Room");
        assert.equal(ir.board, "esp32c6-devkit");
        assert.equal(ir.radio, "wifi");
        assert.equal(ir.bridge, true);

        assertSequentialIds(ir.buses as never, "id");
        for (const bus of ir.buses) {
            assert.deepEqual(Object.keys(bus), BUS_KEYS[bus.kind], `bus ${bus.id} keys`);
        }
        assertSequentialIds(ir.endpoints as never, "localId");
        for (const ep of ir.endpoints) {
            const keys = Object.keys(ep);
            assert.deepEqual(keys.slice(0, ENDPOINT_KEYS.length), ENDPOINT_KEYS);
            assert.ok(keys.length === ENDPOINT_KEYS.length || (keys.length === 9 && keys[8] === "outputBusId"));
            assert.equal(ep.clusterIds.length, ep.clusters.length);
        }
        assertSequentialIds(ir.deviceModules as never, "id");
        for (const mod of ir.deviceModules) {
            assert.deepEqual(Object.keys(mod), MODULE_KEYS);
        }
        assertSequentialIds(ir.lambdas as never, "handlerId");
        for (const lambda of ir.lambdas) {
            assert.deepEqual(Object.keys(lambda), LAMBDA_KEYS);
            assert.equal(typeof new Function(`return (${lambda.source});`)(), "function", "source is a function expression");
        }
        assert.deepEqual(warnings, []);
    });

    it("composes the BME280, smart switch and color light", () => {
        assert.deepEqual(ir.buses[0], { id: 1, kind: "i2c", sda: 6, scl: 7, freqHz: 400000, clockStretchMs: 150 });
        assert.deepEqual(
            ir.endpoints.map(e => [e.localId, e.slug, e.name, e.deviceTypeName, e.deviceTypeId, e.clusterIds, e.outputBusId]),
            [
                [1, "climate/temperature", "Living Room Temperature", "TemperatureSensor", 0x0302, [0x0402], undefined],
                [2, "climate/humidity", "Living Room Humidity", "HumiditySensor", 0x0307, [0x0405], undefined],
                [3, "floor-lamp/light", "Floor Lamp", "OnOffLight", 0x0100, [0x0006], 3],
                [4, "accent-lamp", "Accent Lamp", "ExtendedColorLight", 0x010d, [0x0006, 0x0008, 0x0300], 4],
            ],
        );
        assert.deepEqual(ir.endpoints[2].features, { on_off: ["Lighting"] });
        assert.deepEqual(ir.endpoints[3].features, {
            on_off: ["Lighting"],
            level_control: ["OnOff", "Lighting"],
            color_control: ["HueSaturation", "Xy", "ColorTemperature"],
        });
        assert.deepEqual(ir.buses[2], { id: 3, kind: "gpio_out", pin: 19, inverted: false, openDrain: false, initialLevel: 0 });

        const [mod] = ir.deviceModules;
        assert.equal(mod.specifier, "@matterforge/driver-bme280/device");
        assert.match(mod.resolvedPath, /packages\/drivers\/bme280\/bme280\.device\.ts$/);
        assert.deepEqual(mod.config, { busId: 1, addr: 0x76, tempEpId: 1, humidityEpId: 2, pollIntervalMs: 30000 });
    });

    it("serializes explicit env bags and routes", () => {
        const routes = ir.lambdas.map(l => [l.handlerId, l.sourceKind, l.sourceId, l.param, l.env]);
        assert.deepEqual(routes, [
            [1, "gpio_click", 2, 0, { light: { __mf_ep: 3 } }],
            [2, "matter_attr", 3, 0x0000, { light: { __mf_ep: 3 }, autoOffMs: 180 * 60_000 }],
            [3, "matter_attr", 1, 0x0000, { lamp: { __mf_ep: 4 }, limitC: 28 }],
            [4, "timer_interval", 1, 36000, { lamp: { __mf_ep: 4 } }],
        ]);
        assert.match(ir.lambdas[0].source, /env\.light\.toggle\(\)/);
        // The temperature lambda receives °C: the raw centi-degree MeasuredValue is converted by a wrapper
        assert.match(ir.lambdas[2].source, /^function \(ctx, env, raw\) \{ return \(\(ctx, env, celsius\) =>/);
        assert.match(ir.lambdas[2].source, /raw \/ 100\); \}$/);
    });

    it("runs the lambdas and the BME280 driver against a simulated __mf", () => {
        const sim = simulate(ir as DeviceBuildIR, { modules: { "@matterforge/driver-bme280/device": bme280Main } });
        const invokes = () => sim.mf.calls.filter(c => c.fn === "matterInvoke").map(c => c.args);

        // Wall button: single click toggles the floor lamp (endpoint 3, OnOff Toggle)
        sim.click(2);
        assert.deepEqual(invokes(), [[3, 0x0006, 0x02, null]]);
        assert.equal(sim.mf.matterGet(3, 0x0006, 0x0000), true);

        // Auto-off after 180 minutes
        sim.advance(180 * 60_000 - 1);
        assert.equal(sim.mf.matterGet(3, 0x0006, 0x0000), true);
        sim.advance(1);
        assert.equal(sim.mf.matterGet(3, 0x0006, 0x0000), false);

        // 28.5 °C reported on the temperature endpoint turns the accent lamp on in red, once
        sim.mf.calls.length = 0;
        sim.setAttribute(1, 0x0402, 0x0000, 2850);
        sim.setAttribute(1, 0x0402, 0x0000, 2900);
        assert.deepEqual(invokes(), [
            [4, 0x0006, 0x01, null],
            [4, 0x0300, 0x06, { hue: 0, saturation: 254, transitionTime: 0, optionsMask: 0, optionsOverride: 0 }],
            [4, 0x0008, 0x04, { level: 200, transitionTime: 0, optionsMask: 0, optionsOverride: 0 }],
        ]);
        sim.mf.calls.length = 0;
        sim.setAttribute(1, 0x0402, 0x0000, 2700);
        sim.setAttribute(1, 0x0402, 0x0000, 2810);
        assert.equal(invokes().length, 3, "warns again after cooling down");

        assert.deepEqual(
            sim.mf.logs.filter(l => l.level <= 1),
            [{ level: 1, msg: "[m1] BME280 @0x76: chip id 0x0, expected 0x60" }],
            "no lambda errors; the unanswered I2C bus reads chip id 0",
        );
    });
});
