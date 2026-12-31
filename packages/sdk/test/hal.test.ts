import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { bme280 } from "@matterforge/driver-bme280";
import { sht4x } from "@matterforge/driver-sht4x";
import { smartSwitch } from "@matterforge/driver-smart-switch";
import {
    boards,
    defineDevice,
    defineModule,
    getBuildWarnings,
    MatterForgeError,
    type AcDimmerOptions,
    type DeviceBuilder,
} from "../src/index.ts";
import { loadDevice } from "../src/node.ts";
import { simulate } from "../src/sim.ts";

const THIS_FILE = /hal\.test\.ts:\d+:\d+/g;

/** A light so the device has at least one endpoint. */
function lamp(dev: DeviceBuilder) {
    dev.matter.onOffLight({ id: "lamp" });
}

describe("GPIO claims", () => {
    it("rejects a pin claimed twice, naming the pin and both callers", () => {
        assert.throws(
            () =>
                defineDevice({ name: "dup-gpio", board: boards.esp32c6_devkit }, dev => {
                    lamp(dev);
                    dev.scope("kitchen", dev => dev.gpioOut({ pin: 10, label: "relay" }));
                    dev.scope("hall", dev => dev.gpioIn({ pin: 10, label: "button" }));
                }),
            (error: Error) => {
                assert.ok(error instanceof MatterForgeError);
                assert.match(error.message, /^GPIO10 conflict: already claimed by gpioOut "kitchen\/relay" \(at .*hal\.test\.ts:\d+:\d+\), claimed again by gpioIn "hall\/button" \(at .*hal\.test\.ts:\d+:\d+\)$/);
                const [first, second] = error.message.match(THIS_FILE)!;
                assert.notEqual(first, second, "each side points at its own call site");
                return true;
            },
        );
    });

    it("rejects two module instances wired to the same pin", () => {
        assert.throws(
            () =>
                defineDevice({ name: "dup-switch", board: boards.esp32c6_devkit }, dev => {
                    dev.use(smartSwitch({ name: "Kitchen", buttonPin: 18, relayPin: 19 }));
                    dev.use(smartSwitch({ name: "Hall", buttonPin: 20, relayPin: 19 }));
                }),
            /GPIO19 conflict: already claimed by gpioOut "kitchen\/relay" .*claimed again by gpioOut "hall\/relay"/,
        );
    });

    it("rejects pins the board does not have or reserves", () => {
        assert.throws(
            () => defineDevice({ name: "flash-pin", board: boards.esp32c3_devkit }, dev => void dev.gpioOut({ pin: 12 as never })),
            /gpioOut "gpio-out": pin GPIO12 is reserved on ESP32-C3-DevKitM-1 \(SPI flash \(SPIHD\)\)/,
        );
        assert.throws(
            () => defineDevice({ name: "no-pin", board: boards.esp32c6_devkit }, dev => void dev.gpioIn({ pin: 40 as never })),
            /GPIO40 does not exist on ESP32-C6-DevKitC-1; valid GPIOs: 0, 1, 2/,
        );
        assert.throws(
            () => defineDevice({ name: "adc-pin", board: boards.esp32c6_devkit }, dev => void dev.adc({ pin: 10 })),
            /GPIO10 has no ADC1 channel on ESP32-C6-DevKitC-1; ADC pins: 0, 1, 2, 3, 4, 5, 6/,
        );
    });

    it("warns about strapping and console pins", () => {
        const ir = defineDevice({ name: "strapping", board: boards.esp32c6_devkit }, dev => {
            lamp(dev);
            dev.gpioIn({ pin: 9, label: "boot-button" });
            dev.uart({ tx: 16, rx: 17 });
        });
        assert.deepEqual(getBuildWarnings(ir), [
            `gpioIn "boot-button": pin GPIO9 is a strapping pin (BOOT button); an external pull-up/down can change the boot mode`,
            `uart "uart": tx GPIO16 is also wired to the UART0 TX (console) on ESP32-C6-DevKitC-1`,
            `uart "uart": rx GPIO17 is also wired to the UART0 RX (console) on ESP32-C6-DevKitC-1`,
        ]);
    });

    it("enforces peripheral counts", () => {
        assert.throws(
            () =>
                defineDevice({ name: "two-i2c", board: boards.esp32c3_devkit }, dev => {
                    dev.i2c({ sda: 4, scl: 5 });
                    dev.i2c({ sda: 6, scl: 7 });
                }),
            /i2c "i2c" \(at .*\): ESP32-C3-DevKitM-1 has only 1 I2C controller\(s\)/,
        );
    });
});

describe("AC dimmers", () => {
    const PINS = { gatePin: 18, zeroCrossPin: 19 };
    const build = (...dimmers: AcDimmerOptions[]) =>
        defineDevice({ name: "dimmers", board: boards.esp32c6_devkit }, dev => {
            lamp(dev);
            dimmers.forEach((options, i) => (dev as DeviceBuilder).acDimmer({ label: `d${i + 1}`, ...options }));
        });

    it("lowers examples/dimmer to the DESIGN.md §2.4 bus shape with the defaults filled in", async () => {
        const { ir, warnings } = await loadDevice(new URL("../../../examples/dimmer/device.ts", import.meta.url).pathname);
        assert.deepEqual(ir.buses, [
            {
                id: 1,
                kind: "ac_dimmer",
                gatePin: 18,
                zeroCrossPin: 19,
                zeroCrossPull: "none",
                inverted: false,
                min: 0.08,
                max: 0.95,
                rampMs: 400,
                zeroOffsetUs: 0,
                startBoostMs: 0,
                startBoostPower: 0.3,
            },
        ]);
        assert.equal(ir.endpoints[0].outputBusId, 1);
        assert.deepEqual(warnings, []);
        assert.deepEqual(build(PINS).buses, ir.buses, "min and max default to the example's values");
    });

    it("shares the zero-cross pin between up to 3 dimmers, but with nothing else", () => {
        const three = [18, 20, 21].map(gatePin => ({ gatePin, zeroCrossPin: 19 }));
        assert.equal(build(...three).buses.length, 3);
        assert.throws(() => build(...three, { gatePin: 22, zeroCrossPin: 19 }), /acDimmer "d4" .*has only 3 MCPWM outputs for AC dimmers/);
        assert.throws(() => build(PINS, { gatePin: 19, zeroCrossPin: 19 }), /"d2" .*gatePin and zeroCrossPin must be different pins/);
        assert.throws(() => build(PINS, PINS), /GPIO18 conflict: already claimed by acDimmer "d1" .*claimed again by acDimmer "d2"/);
        const withOutput = (first: boolean) =>
            defineDevice({ name: "zc-conflict", board: boards.esp32c6_devkit }, dev => {
                lamp(dev);
                if (first) dev.gpioOut({ pin: 19 });
                dev.acDimmer({ gatePin: 18, zeroCrossPin: 19 });
                dev.gpioOut({ pin: 19 });
            });
        assert.throws(() => withOutput(false), /GPIO19 conflict: already claimed by acDimmer .*claimed again by gpioOut/);
        assert.throws(() => withOutput(true), /GPIO19 conflict: already claimed by gpioOut .*claimed again by acDimmer/);
    });

    it("rejects dimmers that disagree on the zero-cross input, naming both", () => {
        const second = { gatePin: 20, zeroCrossPin: 19 };
        assert.throws(
            () => build(PINS, { ...second, zeroCrossPin: 21 }),
            /acDimmer "d2" .*: zeroCrossPin is 21, but acDimmer "d1" .* has 19; all AC dimmers of a device share one zero-cross input/,
        );
        assert.throws(() => build({ ...PINS, zeroCrossPull: "up" }, second), /zeroCrossPull is "none", but acDimmer "d1" .* has "up"/);
        assert.throws(() => build(PINS, { ...second, zeroOffsetUs: -50 }), /zeroOffsetUs is -50, but acDimmer "d1" .* has 0/);
    });

    it("rejects values out of range and chips without MCPWM", () => {
        const bad = (options: Partial<AcDimmerOptions>, message: RegExp) => assert.throws(() => build({ ...PINS, ...options }), message);
        bad({ min: 0.5, max: 0.5 }, /min \(0\.5\) must be below max \(0\.5\)/);
        bad({ min: -0.1 }, /min must be a number in 0\.\.1, got -0\.1/);
        bad({ max: 95 }, /max must be a number in 0\.\.1, got 95/);
        bad({ max: Number.NaN }, /max must be a number in 0\.\.1/);
        bad({ rampMs: 9 }, /rampMs must be an integer in 10\.\.10000/);
        bad({ zeroOffsetUs: 2001 }, /zeroOffsetUs must be an integer in -2000\.\.2000/);
        bad({ startBoostMs: 2001 }, /startBoostMs must be an integer in 0\.\.2000/);
        bad({ startBoostPower: 0 }, /startBoostPower must be above 0/);
        assert.equal(build({ ...PINS, min: 0, max: 1 }).buses.length, 1);
        assert.throws(
            () => defineDevice({ name: "c3-dimmer", board: boards.esp32c3_devkit }, dev => void dev.acDimmer({ gatePin: 4, zeroCrossPin: 5 })),
            /ESP32-C3-DevKitM-1 has no MCPWM peripheral, which AC dimmers need/,
        );
    });

    it("warns about a strapping or shared zero-cross pin once, and refuses a reserved one", () => {
        const warnings = (zeroCrossPin: number) => getBuildWarnings(build({ gatePin: 18, zeroCrossPin }, { gatePin: 20, zeroCrossPin }));
        assert.deepEqual(warnings(12), [`acDimmer "d1": zeroCrossPin GPIO12 is also wired to the USB D- on ESP32-C6-DevKitC-1`]);
        assert.deepEqual(warnings(9), [
            `acDimmer "d1": zeroCrossPin GPIO9 is a strapping pin (BOOT button); an external pull-up/down can change the boot mode`,
        ]);
        assert.deepEqual(warnings(19), []);
        assert.throws(() => warnings(24), /zeroCrossPin GPIO24 is reserved on ESP32-C6-DevKitC-1 \(SPI flash \(SPICS0\)\)/);
    });

    it("refuses a gate pin that can be active during reset, with the reason and pins to use instead", () => {
        const message = (options: Partial<AcDimmerOptions>) => {
            try {
                build({ ...PINS, ...options });
            } catch (error) {
                assert.ok(error instanceof MatterForgeError);
                return error.message;
            }
            return undefined;
        };
        const risk = "on ESP32-C6-DevKitC-1 and can be high during reset, which would switch the mains lamp on";
        const instead = "use another pin, e.g. GPIO20, GPIO21, GPIO22, GPIO23";
        assert.equal(message({ gatePin: 13, zeroCrossPin: 9 }), `acDimmer "d1": gatePin GPIO13 is also wired to the USB D+ ${risk}; ${instead}`);
        assert.equal(message({ gatePin: 16 }), `acDimmer "d1": gatePin GPIO16 is also wired to the UART0 TX (console) ${risk}; ${instead}`);
        assert.equal(message({ gatePin: 15 }), `acDimmer "d1": gatePin GPIO15 is a strapping pin (JTAG source) ${risk}; ${instead}`);
        assert.equal(message({ gatePin: 24 }), `acDimmer "d1": gatePin GPIO24 is reserved on ESP32-C6-DevKitC-1 (SPI flash (SPICS0)); ${instead}`);
        assert.match(message({ gatePin: 9, inverted: true })!, /can be low during reset/);
        assert.match(message({ gatePin: 13, zeroCrossPin: 22 })!, /e\.g\. GPIO19, GPIO20, GPIO21, GPIO23$/, "the zero-cross pin is taken");
    });

    it("accepts exactly the gate pins without another function, without warnings", () => {
        for (const board of [boards.esp32c6_devkit, boards.esp32h2_devkit]) {
            const accepted = Array.from({ length: 41 }, (_, pin) => pin).filter(gatePin => {
                try {
                    const ir = defineDevice({ name: "gate", board }, dev => {
                        lamp(dev);
                        (dev as DeviceBuilder).acDimmer({ gatePin, zeroCrossPin: gatePin === 11 ? 10 : 11 });
                    });
                    assert.deepEqual(getBuildWarnings(ir), []);
                    return true;
                } catch (error) {
                    assert.ok(error instanceof MatterForgeError, String(error));
                    return false;
                }
            });
            assert.deepEqual(accepted, board.gpio.filter(pin => !(pin in board.strapping) && !(pin in board.shared)));
        }
    });

    it("drives onOffLight and dimmableLight, not extendedColorLight", () => {
        const light = (kind: "onOffLight" | "dimmableLight" | "extendedColorLight") =>
            defineDevice({ name: "outputs", board: boards.esp32c6_devkit }, dev => {
                dev.matter[kind]({ id: "lamp", output: dev.acDimmer({ gatePin: 18, zeroCrossPin: 19 }) as never });
            }).endpoints[0].outputBusId;
        assert.equal(light("onOffLight"), 1);
        assert.equal(light("dimmableLight"), 1);
        assert.throws(() => light("extendedColorLight"), /output cannot be a acDimmer bus \(allowed: rmtLed, pwm\)/);
    });
});

describe("simulated light outputs", () => {
    const ir = defineDevice({ name: "links", board: boards.esp32c6_devkit }, dev => {
        const dimmer = dev.acDimmer({ gatePin: 18, zeroCrossPin: 19 });
        const pwm = dev.pwm({ pin: 20 });
        const relay = dev.gpioOut({ pin: 21 });
        dev.matter.dimmableLight({ id: "dimmed", output: dimmer });
        dev.matter.onOffLight({ id: "strip", output: pwm });
        dev.matter.onOffLight({ id: "relay", output: relay });
        dev.every(1000, { dimmer }, (_ctx, env) => env.dimmer.set(0.5));
    });

    it("follow OnOff and CurrentLevel through the firmware link", () => {
        const { mf, setAttribute } = simulate(ir);
        const outputs = () => [...mf.brightness];
        assert.deepEqual(outputs(), [[1, 0], [2, 0]], "off at boot; gpio_out has no link");
        setAttribute(1, 0x0008, 0x0000, 127);
        assert.equal(mf.brightness.get(1), 0, "a level alone does not turn the lamp on");
        setAttribute(1, 0x0006, 0x0000, true);
        assert.equal(mf.brightness.get(1), 0.5);
        setAttribute(1, 0x0008, 0x0000, 254);
        setAttribute(2, 0x0006, 0x0000, true);
        setAttribute(3, 0x0006, 0x0000, true);
        assert.deepEqual(outputs(), [[1, 1], [2, 1]]);
        setAttribute(1, 0x0006, 0x0000, false);
        assert.equal(mf.brightness.get(1), 0);
        assert.deepEqual(mf.calls.filter(c => c.fn === "pwmSet"), [], "no JS runs for the link");
    });

    it("are overridden by set() until the next attribute change", () => {
        const { mf, advance, setAttribute } = simulate(ir);
        advance(1000);
        assert.deepEqual(mf.calls.filter(c => c.fn === "pwmSet").map(c => c.args), [[1, 32768]]);
        assert.equal(mf.brightness.get(1), 0.5);
        setAttribute(1, 0x0006, 0x0000, true);
        assert.equal(mf.brightness.get(1), 1);
    });
});

describe("I2C addresses", () => {
    it("rejects the same address twice on one bus, naming both drivers", () => {
        assert.throws(
            () =>
                defineDevice({ name: "dup-i2c", board: boards.esp32c6_devkit }, dev => {
                    const bus = dev.i2c({ sda: 6, scl: 7 });
                    dev.use(bme280({ bus, id: "upstairs" }));
                    dev.use(bme280({ bus, id: "downstairs" }));
                }),
            (error: Error) => {
                assert.match(
                    error.message,
                    /^I2C address 0x76 conflict on bus "i2c" \(sda=6, scl=7\): already used by bme280 "upstairs" \(at .*\), claimed again by bme280 "downstairs" \(at .*\)$/,
                );
                return true;
            },
        );
    });

    it("allows the same address on different buses, and different addresses on one bus", () => {
        const ir = defineDevice({ name: "two-bme", board: boards.esp32c6_devkit }, dev => {
            const a = dev.i2c({ sda: 6, scl: 7, label: "i2c-a" });
            const b = dev.i2c({ sda: 4, scl: 5, label: "i2c-b" });
            dev.use(bme280({ bus: a, id: "a" }));
            dev.use(bme280({ bus: b, id: "b" }));
            dev.use(bme280({ bus: a, id: "c", address: 0x77 }));
        });
        assert.deepEqual(
            ir.deviceModules.map(m => [m.config.busId, m.config.addr]),
            [
                [1, 0x76],
                [2, 0x76],
                [1, 0x77],
            ],
        );
    });

    it("shares one bus between independent modules through requireI2c", () => {
        // Two npm modules that each only know the pins they were told about
        const climate = defineModule((dev, o: { sda: number; scl: number }) =>
            dev.use(bme280({ bus: dev.requireI2c({ sda: o.sda, scl: o.scl, freqHz: 400_000 }), id: "climate" })),
        );
        const precise = defineModule((dev, o: { sda: number; scl: number }) =>
            dev.use(sht4x({ bus: dev.requireI2c({ sda: o.sda, scl: o.scl, freqHz: 100_000 }), id: "precise" })),
        );
        const ir = defineDevice({ name: "shared-i2c", board: boards.esp32c6_devkit }, dev => {
            dev.use(climate({ sda: 6, scl: 7 }));
            dev.use(precise({ sda: 6, scl: 7 }));
        });
        assert.deepEqual(ir.buses, [{ id: 1, kind: "i2c", sda: 6, scl: 7, freqHz: 100_000, clockStretchMs: 150 }]);
        assert.deepEqual(
            ir.deviceModules.map(m => [m.specifier, m.config.busId, m.config.addr]),
            [
                ["@matterforge/driver-bme280/device", 1, 0x76],
                ["@matterforge/driver-sht4x/device", 1, 0x44],
            ],
        );
        assert.deepEqual(getBuildWarnings(ir), [`I2C bus "i2c" clock lowered from 400000 Hz to 100000 Hz`]);
    });

    it("requireI2c() without pins returns the only bus and refuses to guess between several", () => {
        const ir = defineDevice({ name: "implicit-i2c", board: boards.esp32c6_devkit }, dev => {
            dev.i2c({ sda: 6, scl: 7 });
            dev.use(sht4x({ bus: dev.requireI2c() }));
        });
        assert.equal(ir.buses.length, 1);
        assert.throws(
            () =>
                defineDevice({ name: "ambiguous-i2c", board: boards.esp32c6_devkit }, dev => {
                    dev.i2c({ sda: 6, scl: 7, label: "left" });
                    dev.i2c({ sda: 4, scl: 5, label: "right" });
                    dev.requireI2c();
                }),
            /dev\.requireI2c\(\): 2 I2C buses exist \("left" sda=6 scl=7, "right" sda=4 scl=5\); pass \{ sda, scl \} to pick one/,
        );
    });
});

describe("scopes and lambdas", () => {
    it("namespaces module endpoints so instances never collide", () => {
        const ir = defineDevice({ name: "two-switches", board: boards.esp32c6_devkit }, dev => {
            dev.use(smartSwitch({ name: "Kitchen", buttonPin: 18, relayPin: 19 }));
            dev.scope("upstairs", dev => dev.use(smartSwitch({ name: "Kitchen", buttonPin: 20, relayPin: 21 })));
        });
        assert.deepEqual(
            ir.endpoints.map(e => e.slug),
            ["kitchen/light", "upstairs/kitchen/light"],
        );
        assert.throws(
            () =>
                defineDevice({ name: "same-scope", board: boards.esp32c6_devkit }, dev => {
                    dev.use(smartSwitch({ name: "Kitchen", buttonPin: 18, relayPin: 19 }));
                    dev.use(smartSwitch({ name: "Kitchen", buttonPin: 20, relayPin: 21 }));
                }),
            /Endpoint slug "kitchen\/light" is defined twice: .*wrap module instances in dev\.scope\(\) with distinct slugs/,
        );
    });

    it("rejects env values that cannot reach the device", () => {
        const build = (env: object) =>
            defineDevice({ name: "bad-env", board: boards.esp32c6_devkit }, dev => {
                lamp(dev);
                dev.every(1000, env as never, () => {});
            });
        assert.throws(() => build({ f: () => 1 }), /env\.f is a function; lambdas run on the device and cannot call host functions/);
        assert.throws(() => build({ list: [1, 2] }), /env\.list is an array; env values must be numbers, strings, booleans, null or endpoint\/bus handles/);
        assert.throws(() => build({ n: Number.NaN }), /env\.n is NaN; only finite numbers/);
    });

    it("rejects async lambdas and handles from another device", () => {
        assert.throws(
            () =>
                defineDevice({ name: "async", board: boards.esp32c6_devkit }, dev => {
                    lamp(dev);
                    dev.every(1000, {}, (async () => {}) as never);
                }),
            /async functions are not supported on the device; use ctx\.after\(\) for delays/,
        );
        let foreign: unknown;
        defineDevice({ name: "a", board: boards.esp32c6_devkit }, dev => {
            foreign = dev.matter.onOffLight({ id: "x" });
        });
        assert.throws(
            () =>
                defineDevice({ name: "b", board: boards.esp32c6_devkit }, dev => {
                    lamp(dev);
                    dev.every(1000, { foreign } as never, () => {});
                }),
            /env\.foreign is endpoint "x" from a different defineDevice\(\)/,
        );
    });

    it("captures method-shorthand lambdas as function expressions", () => {
        const handlers = {
            tick(ctx: { log(msg: string): void }) {
                ctx.log("tick");
            },
        };
        const ir = defineDevice({ name: "shorthand", board: boards.esp32c6_devkit }, dev => {
            lamp(dev);
            dev.every(500, {}, handlers.tick);
        });
        assert.match(ir.lambdas[0].source, /^function \(ctx\s*\) \{/);
        assert.equal(ir.lambdas[0].param, 5);
    });
});

describe("device name", () => {
    const named = (name: string) => defineDevice({ name, board: boards.esp32c6_devkit }, lamp);

    it("is the Matter ProductName and derives the device slug", () => {
        assert.deepEqual([named("Smart Plug").name, named("Smart Plug").displayName], ["smart-plug", "Smart Plug"]);
        assert.equal(named("living-room").name, "living-room", "an existing slug keeps its ProductID and paths");
        assert.equal(named("Café  Lamp #2").name, "cafe-lamp-2");
        assert.equal(named(" Kitchen Plug ").name, "kitchen-plug");
        assert.match(named("Розетка").name, /^device-[0-9a-f]{8}$/);
        assert.notEqual(named("Розетка").name, named("Лампа").name);
    });

    it("rejects names that do not fit ProductName", () => {
        assert.throws(() => named(""), /must be 1-32 bytes/);
        assert.throws(() => named("   "), /must be 1-32 bytes/);
        assert.equal(named("Розетка на кухні!").displayName, "Розетка на кухні!"); // 31 bytes
        assert.throws(() => named("Розетка у вітальні"), /must be 1-32 bytes/); // 18 characters, 33 bytes
        assert.throws(() => named("Tab\tName"), /without control characters/);
    });
});
