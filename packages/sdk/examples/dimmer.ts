import { boards, defineDevice } from "@matterforge/sdk";

/**
 * Mains lamp on a TRIAC dimmer module with a zero-cross output, on an ESP32-C6-DevKitC-1 over Thread:
 * - gate on GPIO18, with a 10 kOhm resistor from GPIO18 to GND
 * - zero-cross on GPIO19
 *
 * The module carries live mains. Read "AC dimmer" in packages/sdk/README.md before you wire or power it.
 */
export default defineDevice({ name: "Dimmer", board: boards.esp32c6_devkit, radio: "thread" }, dev => {
    const out = dev.acDimmer({
        gatePin: 18,
        zeroCrossPin: 19,
        min: 0.08, // raise it when the bulb flickers or goes dark at the lowest brightness
        max: 0.95,
    });
    dev.matter.dimmableLight({ id: "lamp", name: "Living Room", output: out });
});
