import { bme280 } from "@matterforge/driver-bme280";
import { smartSwitch } from "@matterforge/driver-smart-switch";
import { boards, defineDevice } from "@matterforge/sdk";

/**
 * Living room controller on an ESP32-C6-DevKitC-1:
 * - BME280 climate sensor on I2C (GPIO6 SDA / GPIO7 SCL)
 * - wall button + relay driving the floor lamp, auto-off after 3 hours
 * - WS2812 accent lamp strip on GPIO21 as an Extended Color Light
 * - automation: when the room gets hotter than 28 °C, the accent lamp turns on in red as a warning
 */
export default defineDevice({ name: "living-room", board: boards.esp32c6_devkit, radio: "wifi" }, dev => {
    const i2c = dev.i2c({ sda: 6, scl: 7, freqHz: 400_000 });
    const climate = dev.use(bme280({ bus: i2c, id: "climate", name: "Living Room", pollIntervalMs: 30_000 }));

    dev.use(smartSwitch({ name: "Floor Lamp", buttonPin: 18, relayPin: 19, autoOffMinutes: 180 }));

    const strip = dev.rmtLed({ pin: 21, ledCount: 60, label: "accent-strip" });
    const lamp = dev.matter.extendedColorLight({ id: "accent-lamp", name: "Accent Lamp", output: strip });

    climate.temperature.onChange({ lamp, limitC: 28 }, (ctx, env, celsius) => {
        const hot = celsius !== null && celsius > env.limitC;
        if (hot && !ctx.state.warned) {
            ctx.log("living room at " + celsius + " C, above " + env.limitC + " C");
            env.lamp.setOn(true);
            env.lamp.setHueSat(0, 254);
            env.lamp.setLevel(200);
        }
        ctx.state.warned = hot;
    });

    dev.every(3_600_000, { lamp }, (ctx, env) => {
        ctx.log("hourly: accent lamp " + (env.lamp.isOn() ? "on" : "off"));
    });
});
