// Type-level checks, verified by `npm run typecheck` (never executed).
import { boards, defineDevice, defineModule } from "../src/index.ts";

defineDevice({ name: "types", board: boards.esp32c3_devkit }, dev => {
    // @ts-expect-error GPIO12 is SPI flash on the ESP32-C3 DevKitM-1
    dev.gpioOut({ pin: 12 });
    const button = dev.gpioIn({ pin: 9 });
    const lamp = dev.matter.extendedColorLight({ id: "lamp", output: dev.rmtLed({ pin: 8, ledCount: 1 }) });
    const temp = dev.matter.temperatureSensor({ id: "temp" });

    button.onClick({ lamp, temp, limit: 3 }, (ctx, env, clicks) => {
        const n: number = clicks;
        env.lamp.setHueSat(0, 254);
        env.lamp.setLevel(n);
        const c: number | null = env.temp.get();
        const limit: number = env.limit;
        ctx.log(String(c! > limit));
        // @ts-expect-error sensors have no toggle()
        env.temp.toggle();
        // @ts-expect-error env values are read-only
        env.limit = 4;
    });

    temp.onChange({}, (_ctx, _env, celsius) => {
        // @ts-expect-error the value is number | null
        const c: number = celsius;
        void c;
    });

    // @ts-expect-error env cannot hold functions
    dev.every(1000, { f: () => 1 }, () => {});

    // @ts-expect-error LevelControl has no "Dimming" feature
    dev.matter.dimmableLight({ id: "x", features: { level_control: ["Dimming"] } });
});

defineDevice({ name: "types-dimmer", board: boards.esp32c6_devkit }, dev => {
    const out = dev.acDimmer({ gatePin: 18, zeroCrossPin: 19 });
    dev.matter.dimmableLight({ id: "lamp", output: out }).onChange({ out }, (_ctx, env) => env.out.set(0.5));
    // @ts-expect-error GPIO30 is SPI flash on the ESP32-C6
    dev.acDimmer({ gatePin: 30, zeroCrossPin: 19 });
    // @ts-expect-error an AC dimmer has no color
    dev.matter.extendedColorLight({ id: "color", output: out });
});

const mod = defineModule((dev, options: { pin: number }) => dev.gpioOut({ pin: options.pin }));
defineDevice({ name: "types2", board: boards.esp32c6_devkit, radio: "thread" }, dev => {
    const relay = dev.use(mod({ pin: 4 }));
    relay.pin satisfies number;
});

// @ts-expect-error the ESP32-C3 has no 802.15.4 radio
defineDevice({ name: "types3", board: boards.esp32c3_devkit, radio: "thread" }, () => {});

// @ts-expect-error the ESP32-H2 has no Wi-Fi radio
defineDevice({ name: "types4", board: boards.esp32h2_devkit, radio: "wifi" }, () => {});
defineDevice({ name: "types5", board: boards.esp32h2_devkit }, dev => {
    dev.gpioOut({ pin: 22 });
    // @ts-expect-error GPIO16 is the in-package SPI flash
    dev.gpioOut({ pin: 16 });
});

// @ts-expect-error the ESP32-C3 has no 802.15.4 radio
defineDevice({ name: "types-c3-mtd", board: boards.esp32c3_devkit, radio: "thread-mtd" }, () => {});
defineDevice({ name: "types-h2-mtd", board: boards.esp32h2_devkit, radio: "thread-mtd" }, () => {});
