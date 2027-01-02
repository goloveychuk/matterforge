import { boards, defineDevice, sht4x } from "@matterforge/sdk";

/**
 * Thread temperature sensor ("thread-mtd": a Minimal Thread Device, which never routes):
 * - Sensirion SHT4x on I2C (GPIO6 SDA / GPIO7 SCL), one low-repeatability reading per minute
 */
export default defineDevice({ name: "Thread Temp", board: boards.esp32c6_devkit, radio: "thread-mtd" }, dev => {
    const i2c = dev.i2c({ sda: 6, scl: 7 });
    const sensor = dev.use(sht4x({ bus: i2c, id: "garden", name: "Garden", precision: "low", pollIntervalMs: 60_000 }));

    sensor.temperature.onChange({ frostC: 2 }, (ctx, env, celsius) => {
        if (celsius !== null && celsius < env.frostC && !ctx.state.frost) {
            ctx.log("frost warning: " + celsius + " C", 1 /* warn */);
        }
        ctx.state.frost = celsius !== null && celsius < env.frostC;
    });
});
