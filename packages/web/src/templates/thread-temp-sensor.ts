import { sht4x } from "@matterforge/driver-sht4x";
import { boards, defineDevice } from "@matterforge/sdk";

/**
 * Battery Thread temperature sensor (build for the esp32c6-thread-mtd SDK: a Minimal Thread Device that never routes):
 * - Sensirion SHT4x on I2C (GPIO6 SDA / GPIO7 SCL), one low-repeatability reading per minute
 * - no bridge endpoints, no LEDs: the radio sleeps between readings
 */
export default defineDevice({ name: "thread-temp", board: boards.esp32c6_devkit, radio: "thread", bridge: false }, dev => {
    const i2c = dev.i2c({ sda: 6, scl: 7 });
    const sensor = dev.use(sht4x({ bus: i2c, id: "garden", name: "Garden", precision: "low", pollIntervalMs: 60_000 }));

    sensor.temperature.onChange({ frostC: 2 }, (ctx, env, celsius) => {
        if (celsius !== null && celsius < env.frostC && !ctx.state.frost) {
            ctx.log("frost warning: " + celsius + " C", 1 /* warn */);
        }
        ctx.state.frost = celsius !== null && celsius < env.frostC;
    });
});
