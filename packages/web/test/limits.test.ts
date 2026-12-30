import assert from "node:assert/strict";
import { test } from "node:test";
import { requiredSdkFeatures, sdkLimitErrors } from "../src/toolchain/limits.ts";
import { chipLabel, TARGETS } from "../src/targets.ts";

const h2 = {
    sdk: "esp32h2-thread-mtd",
    vm: { arena_bytes: 24576, bytecode_max_bytes: 40960, bytecode_storage: "heap" as const },
    limits: { max_device_endpoints: 6 },
};

test("a build within the SDK's capacities passes", () => {
    assert.deepEqual(sdkLimitErrors(h2, { bytecodeBytes: 40960, endpointCount: 6 }), []);
});

test("oversize bytecode and too many endpoints name the SDK and the limit", () => {
    const [bytecode, endpoints] = sdkLimitErrors(h2, { bytecodeBytes: 40961, endpointCount: 7 });
    assert.match(bytecode, /40961 B.*esp32h2-thread-mtd.*40960 B.*vm\.bytecode_max_bytes/);
    assert.match(endpoints, /7 endpoints.*esp32h2-thread-mtd.*6 device endpoints.*limits\.max_device_endpoints/);
});

test("manifests without vm / limits (older SDKs) are not checked", () => {
    assert.deepEqual(sdkLimitErrors({ sdk: "esp32c6-wifi" }, { bytecodeBytes: 1e6, endpointCount: 99 }), []);
});

test("an unknown bytecode size (mf-wasm missing) skips only the bytecode check", () => {
    assert.equal(sdkLimitErrors(h2, { endpointCount: 7 }).length, 1);
});

test("AC dimmers and linked outputs need SDK features that older manifests lack", () => {
    const device = (kind: "ac_dimmer" | "pwm" | "gpio_out", linked = true) =>
        requiredSdkFeatures({
            buses: [{ id: 1, kind }] as never,
            endpoints: [{ localId: 1, clusterIds: [6, 8], outputBusId: linked ? 1 : undefined }] as never,
        });
    assert.deepEqual(device("ac_dimmer"), ["light_link", "ac_dimmer"]);
    assert.deepEqual(device("ac_dimmer", false), ["ac_dimmer"]);
    assert.deepEqual(device("pwm"), ["light_link"]);
    assert.deepEqual(device("pwm", false), []);
    assert.deepEqual(device("gpio_out"), []);

    const usage = { endpointCount: 1, features: device("ac_dimmer") };
    const [error, ...rest] = sdkLimitErrors(h2, usage);
    assert.match(error, /needs light_link and ac_dimmer.*esp32h2-thread-mtd Core SDK.*too old.*updated, or rebuilt/);
    assert.deepEqual(rest, []);
    assert.match(sdkLimitErrors({ ...h2, features: ["light_link"] }, usage)[0], /needs ac_dimmer,/);
    assert.deepEqual(sdkLimitErrors({ ...h2, features: ["light_link", "ac_dimmer"] }, usage), []);
});

test("targets: the four ESP32-H2 SDKs are Thread-only and labelled ESP32-H2", () => {
    const h2Targets = TARGETS.filter(t => t.chip === "esp32h2");
    assert.deepEqual(
        h2Targets.map(t => t.id),
        ["esp32h2-thread", "esp32h2-thread-mtd", "esp32h2-thread-debug", "esp32h2-thread-mtd-debug"],
    );
    assert.ok(h2Targets.every(t => t.radio === "thread" && t.label.startsWith("ESP32-H2 · Thread")));
    assert.equal(chipLabel("esp32c6"), "ESP32-C6");
});
