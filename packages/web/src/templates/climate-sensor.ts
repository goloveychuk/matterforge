import { bme280 } from "@matterforge/driver-bme280";
import { boards, defineDevice } from "@matterforge/sdk";

/**
 * Climate sensor on an ESP32-C6-DevKitC-1:
 * - Bosch BME280 on I2C (GPIO6 SDA / GPIO7 SCL), polled every 15 s → Temperature + Humidity sensor endpoints
 * - status LED on GPIO23 turns on while the air is too humid (mould warning)
 */
export default defineDevice({ name: "Climate Sensor", board: boards.esp32c6_devkit, radio: "wifi" }, dev => {
    const i2c = dev.i2c({ sda: 6, scl: 7, freqHz: 400_000 });
    const climate = dev.use(bme280({ bus: i2c, id: "climate", name: "Bedroom", pollIntervalMs: 15_000 }));
    const led = dev.gpioOut({ pin: 23, label: "humidity-led" });

    climate.humidity.onChange({ led, limitPct: 65 }, (ctx, env, rh) => {
        const humid = rh !== null && rh > env.limitPct;
        if (humid !== !!ctx.state.humid) {
            ctx.log(humid ? "humidity " + rh + " % above " + env.limitPct + " %" : "humidity back to " + rh + " %");
        }
        ctx.state.humid = humid;
        env.led.write(humid);
    });
});
