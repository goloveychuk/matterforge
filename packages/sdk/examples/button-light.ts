import { boards, defineDevice } from "@matterforge/sdk";

/** A light on a relay (GPIO19) with a push button to GND (GPIO18). `matterforge init` starts with this one. */
export default defineDevice({ name: "Button Light", board: boards.esp32c6_devkit, radio: "wifi" }, dev => {
    const button = dev.gpioIn({ pin: 18, pull: "up", debounceMs: 30 });
    const relay = dev.gpioOut({ pin: 19 });
    const light = dev.matter.onOffLight({ id: "light", name: "Light", output: relay });

    // Lambdas run on the ESP32: everything they use must come through the explicit env bag.
    button.onClick({ light }, (ctx, env) => {
        env.light.toggle();
        ctx.log("toggled at " + ctx.nowMs() + " ms");
    });
});
