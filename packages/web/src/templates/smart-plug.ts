import { boards, defineDevice } from "@matterforge/sdk";

/**
 * Smart plug on an ESP32-C6-DevKitC-1:
 * - relay on GPIO19 switched by the Matter On/Off cluster (and the push button on GPIO18)
 * - ACS712-style current sensor on ADC GPIO2, reported as an Electrical Sensor (ElectricalPowerMeasurement)
 * - overload protection: the outlet switches itself off above 2,300 W
 */
export default defineDevice({ name: "smart-plug", board: boards.esp32c6_devkit, radio: "wifi" }, dev => {
    const button = dev.gpioIn({ pin: 18, pull: "up", debounceMs: 30, label: "button" });
    const relay = dev.gpioOut({ pin: 19, label: "relay" });
    const outlet = dev.matter.onOffLight({ id: "outlet", name: "Smart Plug", output: relay });
    const power = dev.matter.electricalPowerSensor({ id: "power", name: "Plug Power", current: "ac" });
    const sense = dev.adc({ pin: 2, attenuationDb: 12, label: "current-sense" });

    button.onClick({ outlet }, (_ctx, env) => {
        env.outlet.toggle();
    });

    // 230 V mains, ACS712-20A: 100 mV/A around a 1,650 mV midpoint (RMS approximated from 16 samples)
    dev.every(1_000, { outlet, power, sense, volts: 230, mvPerAmp: 100, limitW: 2_300 }, (ctx, env) => {
        if (!env.outlet.isOn()) {
            env.power.setPower(0);
            return;
        }
        let sum = 0;
        for (let i = 0; i < 16; i++) {
            const mv = env.sense.readMv() - 1650;
            sum += mv * mv;
        }
        const amps = Math.sqrt(sum / 16) / env.mvPerAmp;
        const watts = Math.round(amps * env.volts);
        env.power.setCurrent(amps);
        env.power.setVoltage(env.volts);
        env.power.setPower(watts);
        if (watts > env.limitW) {
            ctx.log("overload: " + watts + " W, switching off", 1 /* warn */);
            env.outlet.setOn(false);
        }
    });
});
