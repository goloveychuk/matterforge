import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { bme280 } from "@matterforge/driver-bme280";
import main, {
    compensate,
    compensateHumidity,
    compensateHumidityInt,
    compensatePressure,
    compensateTemperature,
    compensateTemperatureInt,
    parseCalibration,
    parseRaw,
} from "@matterforge/driver-bme280/device";
import { boards, defineDevice } from "../src/index.ts";
import { createMockMf, simulate } from "../src/sim.ts";

/*
 * Reference trimming values and ADC readings: the Bosch compensation example (BMP280 datasheet BST-BMP280-DS001
 * §8.1/§8.2, whose temperature and pressure formulas and NVM layout the BME280 shares): dig_T1..T3, dig_P1..P9,
 * adc_T = 519888, adc_P = 415148 → var1 = 128793.1787, var2 = -370.8917052, t_fine = 128422, T = 25.08 °C,
 * p = 100653.27 Pa. Humidity trimming (0xA1, 0xE1..0xE7) uses values typical of production parts, with dig_H4/dig_H5
 * packed into 0xE4..0xE6 nibbles as in the BME280 datasheet Table 16.
 */
const CALIB_0x88 = [
    0x70, 0x6b, // dig_T1 = 27504
    0x43, 0x67, // dig_T2 = 26435
    0x18, 0xfc, // dig_T3 = -1000
    0x7d, 0x8e, // dig_P1 = 36477
    0x43, 0xd6, // dig_P2 = -10685
    0xd0, 0x0b, // dig_P3 = 3024
    0x27, 0x0b, // dig_P4 = 2855
    0x8c, 0x00, // dig_P5 = 140
    0xf9, 0xff, // dig_P6 = -7
    0x8c, 0x3c, // dig_P7 = 15500
    0xf8, 0xc6, // dig_P8 = -14600
    0x70, 0x17, // dig_P9 = 6000
    0x00, // 0xA0 reserved
    0x4b, // 0xA1 dig_H1 = 75
];
const CALIB_0xE1 = [
    0x72, 0x01, // dig_H2 = 370
    0x00, // dig_H3 = 0
    0x13, 0x29, 0x03, // dig_H4 = 0x13 << 4 | 0x9 = 313, dig_H5 = 0x03 << 4 | 0x2 = 50
    0x1e, // dig_H6 = 30
];
// press_msb/lsb/xlsb (adc_P = 0x655AC = 415148), temp (adc_T = 0x7EED0 = 519888), hum (adc_H = 0x6AB2)
const DATA_0xF7 = [0x65, 0x5a, 0xc0, 0x7e, 0xed, 0x00, 0x6a, 0xb2];

const cal = parseCalibration(CALIB_0x88, CALIB_0xE1);

describe("bme280.device.ts compensation", () => {
    it("decodes the trimming parameters from raw NVM bytes", () => {
        assert.deepEqual(cal, {
            T1: 27504,
            T2: 26435,
            T3: -1000,
            P1: 36477,
            P2: -10685,
            P3: 3024,
            P4: 2855,
            P5: 140,
            P6: -7,
            P7: 15500,
            P8: -14600,
            P9: 6000,
            H1: 75,
            H2: 370,
            H3: 0,
            H4: 313,
            H5: 50,
            H6: 30,
        });
        // Negative 12-bit dig_H4/dig_H5 sign-extend through the MSB register
        const negative = parseCalibration(CALIB_0x88, [0, 0, 0, 0xff, 0xf8, 0xfe, 0xf6]);
        assert.deepEqual([negative.H4, negative.H5, negative.H6], [-8, -17, -10]);
    });

    it("decodes the 20-bit and 16-bit ADC values of the burst read", () => {
        assert.deepEqual(parseRaw(DATA_0xF7), { adcP: 415148, adcT: 519888, adcH: 0x6ab2 });
    });

    it("matches the datasheet temperature (integer and double formulas)", () => {
        assert.deepEqual(compensateTemperatureInt(519888, cal), { centiCelsius: 2508, tFine: 128422 });
        const t = compensateTemperature(519888, cal);
        assert.equal(t.tFine, 128422);
        assert.ok(Math.abs(t.celsius - 25.08) < 0.005, `T = ${t.celsius}`);
    });

    it("matches the datasheet pressure", () => {
        const p = compensatePressure(415148, 128422, cal);
        assert.ok(Math.abs(p - 100653.27) < 0.02, `p = ${p}`);
    });

    it("computes humidity with the integer and double formulas", () => {
        assert.equal(compensateHumidityInt(0x6ab2, 128422, cal), 41888); // 40.906 %RH in Q22.10
        const h = compensateHumidity(0x6ab2, 128422, cal);
        assert.ok(Math.abs(h - 40.9089) < 0.0005, `H = ${h}`);
        assert.ok(Math.abs(h - 41888 / 1024) < 0.01, "integer and double formulas agree");
        assert.equal(compensateHumidity(0, 128422, cal), 0, "clamped at 0 %RH");
        assert.equal(compensateHumidityInt(0xffff, 128422, cal), 102400, "clamped at 100 %RH");
    });

    it("compensates a full burst read", () => {
        const reading = compensate(parseRaw(DATA_0xF7), cal);
        assert.equal(reading.centiCelsius, 2508);
        assert.equal(reading.humidityQ10, 41888);
    });
});

describe("bme280.device.ts driver", () => {
    it("checks the chip ID, resets, configures and publishes to Matter", () => {
        const ir = defineDevice({ name: "bme-test", board: boards.esp32c6_devkit }, dev => {
            dev.use(bme280({ bus: dev.i2c({ sda: 6, scl: 7 }), address: 0x77, pollIntervalMs: 5000 }));
        });
        const registers = new Uint8Array(256);
        registers[0xd0] = 0x60;
        registers.set(CALIB_0x88, 0x88);
        registers.set(CALIB_0xE1, 0xe1);
        registers.set(DATA_0xF7, 0xf7);
        const writes: number[][] = [];

        const mf = createMockMf();
        mf.i2c = (busId, addr, tx, rxLen) => {
            assert.deepEqual([busId, addr], [1, 0x77]);
            if (rxLen === 0) {
                writes.push(Array.from(tx));
                return new Uint8Array(0);
            }
            return registers.slice(tx[0], tx[0] + rxLen);
        };
        const sim = simulate(ir, { mf, modules: { "@matterforge/driver-bme280/device": main } });

        sim.advance(100);
        assert.deepEqual(writes, [
            [0xe0, 0xb6], // soft reset
            [0xf2, 0x01], // ctrl_hum: osrs_h x1
            [0xf5, 0xa0], // config: t_sb 1000 ms, filter off
            [0xf4, 0x27], // ctrl_meas: osrs_t x1, osrs_p x1, normal mode
        ]);
        const published = () => mf.calls.filter(c => c.fn === "matterSet").map(c => c.args);
        assert.deepEqual(published(), [
            [1, 0x0402, 0x0000, 2508], // 25.08 °C
            [2, 0x0405, 0x0000, 4091], // 40.91 %RH
        ]);

        sim.advance(5000);
        assert.equal(published().length, 4, "polls every pollIntervalMs");
        assert.deepEqual(mf.logs, []);
    });

    it("refuses a BMP280 (chip ID 0x58)", () => {
        const ir = defineDevice({ name: "bmp-test", board: boards.esp32c6_devkit }, dev => {
            dev.use(bme280({ bus: dev.i2c({ sda: 6, scl: 7 }) }));
        });
        const mf = createMockMf();
        mf.i2c = (_bus, _addr, tx, rxLen) => new Uint8Array(rxLen).fill(tx[0] === 0xd0 ? 0x58 : 0);
        simulate(ir, { mf, modules: { "@matterforge/driver-bme280/device": main } }).advance(60_000);
        assert.deepEqual(mf.logs, [{ level: 1, msg: "[m1] BME280 @0x76: chip id 0x58, expected 0x60 (a BMP280 has no humidity sensor)" }]);
        assert.equal(mf.calls.filter(c => c.fn === "matterSet").length, 0);
    });
});
