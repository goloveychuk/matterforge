/**
 * Bosch BME280 driver (runs on the device). Register map, calibration layout and compensation formulas from the BME280
 * datasheet (BST-BME280-DS002): §4.2.2 trimming parameters, §4.2.3 32-bit integer compensation, §8.1 double precision
 * compensation, §5.4 registers.
 *
 * ES5-compatible: no classes, Map/Set, spread or BigInt. Pressure uses the double formula because the integer one
 * needs 64-bit arithmetic.
 */

import type { DeviceModuleMain, DeviceModuleRuntime } from "@matterforge/sdk/device-runtime";

export interface Bme280Config {
    busId: number;
    addr: number;
    tempEpId: number;
    humidityEpId: number;
    pollIntervalMs: number;
}

export interface Bme280Calibration {
    T1: number;
    T2: number;
    T3: number;
    P1: number;
    P2: number;
    P3: number;
    P4: number;
    P5: number;
    P6: number;
    P7: number;
    P8: number;
    P9: number;
    H1: number;
    H2: number;
    H3: number;
    H4: number;
    H5: number;
    H6: number;
}

export interface Bme280Raw {
    adcT: number;
    adcP: number;
    adcH: number;
}

export interface Bme280Reading {
    /** 0.01 °C, from the 32-bit integer formula. */
    centiCelsius: number;
    /** %RH in Q22.10, from the 32-bit integer formula. */
    humidityQ10: number;
    celsius: number;
    humidity: number;
    pressurePa: number;
}

export var REG_CALIB_TP = 0x88; // 0x88..0xA1, 26 bytes
export var REG_CHIP_ID = 0xd0;
export var REG_RESET = 0xe0;
export var REG_CALIB_H = 0xe1; // 0xE1..0xE7, 7 bytes
export var REG_CTRL_HUM = 0xf2;
export var REG_STATUS = 0xf3;
export var REG_CTRL_MEAS = 0xf4;
export var REG_CONFIG = 0xf5;
export var REG_DATA = 0xf7; // press[3], temp[3], hum[2]
export var CHIP_ID = 0x60;
export var RESET_WORD = 0xb6;

/** Arithmetic right shift without 32-bit wrap-around (Bosch's integer formulas assume no overflow). */
function shr(value: number, bits: number): number {
    return Math.floor(value / Math.pow(2, bits));
}

function u16(b: ArrayLike<number>, i: number): number {
    return b[i] | (b[i + 1] << 8);
}

function s16(b: ArrayLike<number>, i: number): number {
    var v = u16(b, i);
    return v > 0x7fff ? v - 0x10000 : v;
}

function s8(v: number): number {
    return v > 0x7f ? v - 0x100 : v;
}

/** Decodes the trimming parameters: `tp` = 26 bytes from 0x88, `h` = 7 bytes from 0xE1 (datasheet Table 16). */
export function parseCalibration(tp: ArrayLike<number>, h: ArrayLike<number>): Bme280Calibration {
    if (tp.length < 26 || h.length < 7) {
        throw new Error("BME280 calibration needs 26 + 7 bytes");
    }
    return {
        T1: u16(tp, 0),
        T2: s16(tp, 2),
        T3: s16(tp, 4),
        P1: u16(tp, 6),
        P2: s16(tp, 8),
        P3: s16(tp, 10),
        P4: s16(tp, 12),
        P5: s16(tp, 14),
        P6: s16(tp, 16),
        P7: s16(tp, 18),
        P8: s16(tp, 20),
        P9: s16(tp, 22),
        H1: tp[25],
        H2: s16(h, 0),
        H3: h[2],
        // dig_H4 = 0xE4[7:0] / 0xE5[3:0], dig_H5 = 0xE6[7:0] / 0xE5[7:4], both signed 12-bit
        H4: s8(h[3]) * 16 + (h[4] & 0x0f),
        H5: s8(h[5]) * 16 + ((h[4] >> 4) & 0x0f),
        H6: s8(h[6]),
    };
}

/** Decodes the 8-byte burst read from 0xF7. */
export function parseRaw(d: ArrayLike<number>): Bme280Raw {
    return {
        adcP: (d[0] << 12) | (d[1] << 4) | (d[2] >> 4),
        adcT: (d[3] << 12) | (d[4] << 4) | (d[5] >> 4),
        adcH: (d[6] << 8) | d[7],
    };
}

/** Datasheet §4.2.3 `BME280_compensate_T_int32`: temperature in 0.01 °C and t_fine. */
export function compensateTemperatureInt(adcT: number, c: Bme280Calibration): { centiCelsius: number; tFine: number } {
    var var1 = shr((shr(adcT, 3) - c.T1 * 2) * c.T2, 11);
    var d = shr(adcT, 4) - c.T1;
    var var2 = shr(shr(d * d, 12) * c.T3, 14);
    var tFine = var1 + var2;
    return { centiCelsius: shr(tFine * 5 + 128, 8), tFine: tFine };
}

/** Datasheet §8.1 `BME280_compensate_T_double`: temperature in °C and t_fine. */
export function compensateTemperature(adcT: number, c: Bme280Calibration): { celsius: number; tFine: number } {
    var var1 = (adcT / 16384.0 - c.T1 / 1024.0) * c.T2;
    var d = adcT / 131072.0 - c.T1 / 8192.0;
    var var2 = d * d * c.T3;
    return { celsius: (var1 + var2) / 5120.0, tFine: Math.floor(var1 + var2) };
}

/** Datasheet §8.1 `BME280_compensate_P_double`: pressure in Pa. */
export function compensatePressure(adcP: number, tFine: number, c: Bme280Calibration): number {
    var var1 = tFine / 2.0 - 64000.0;
    var var2 = (var1 * var1 * c.P6) / 32768.0;
    var2 = var2 + var1 * c.P5 * 2.0;
    var2 = var2 / 4.0 + c.P4 * 65536.0;
    var1 = ((c.P3 * var1 * var1) / 524288.0 + c.P2 * var1) / 524288.0;
    var1 = (1.0 + var1 / 32768.0) * c.P1;
    if (var1 === 0) {
        return 0;
    }
    var p = 1048576.0 - adcP;
    p = ((p - var2 / 4096.0) * 6250.0) / var1;
    var1 = (c.P9 * p * p) / 2147483648.0;
    var2 = (p * c.P8) / 32768.0;
    return p + (var1 + var2 + c.P7) / 16.0;
}

/** Datasheet §4.2.3 `bme280_compensate_H_int32`: humidity in %RH as Q22.10 (divide by 1024). */
export function compensateHumidityInt(adcH: number, tFine: number, c: Bme280Calibration): number {
    var v = tFine - 76800;
    v =
        shr(adcH * 16384 - c.H4 * 1048576 - c.H5 * v + 16384, 15) *
        shr((shr(shr(v * c.H6, 10) * (shr(v * c.H3, 11) + 32768), 10) + 2097152) * c.H2 + 8192, 14);
    v = v - shr(shr(shr(v, 15) * shr(v, 15), 7) * c.H1, 4);
    v = v < 0 ? 0 : v;
    v = v > 419430400 ? 419430400 : v;
    return shr(v, 12);
}

/** Datasheet §8.1 `BME280_compensate_H_double`: humidity in %RH. */
export function compensateHumidity(adcH: number, tFine: number, c: Bme280Calibration): number {
    var h = tFine - 76800.0;
    h =
        (adcH - (c.H4 * 64.0 + (c.H5 / 16384.0) * h)) *
        ((c.H2 / 65536.0) * (1.0 + (c.H6 / 67108864.0) * h * (1.0 + (c.H3 / 67108864.0) * h)));
    h = h * (1.0 - (c.H1 * h) / 524288.0);
    return h > 100.0 ? 100.0 : h < 0.0 ? 0.0 : h;
}

/** Compensates one burst read. */
export function compensate(raw: Bme280Raw, c: Bme280Calibration): Bme280Reading {
    var ti = compensateTemperatureInt(raw.adcT, c);
    var td = compensateTemperature(raw.adcT, c);
    var hq = compensateHumidityInt(raw.adcH, ti.tFine, c);
    return {
        centiCelsius: ti.centiCelsius,
        humidityQ10: hq,
        celsius: td.celsius,
        humidity: compensateHumidity(raw.adcH, td.tFine, c),
        pressurePa: compensatePressure(raw.adcP, td.tFine, c),
    };
}

export interface Bme280Api {
    /** Last compensated reading, or null before the first one. */
    last(): Bme280Reading | null;
    /** Reads and publishes now. */
    poll(): void;
}

const main: DeviceModuleMain<Bme280Config, Bme280Api> = function (config, rt: DeviceModuleRuntime) {
    var bus = config.busId;
    var addr = config.addr;
    var cal: Bme280Calibration | null = null;
    var last: Bme280Reading | null = null;
    var failures = 0;

    function read(reg: number, len: number): Uint8Array {
        var tx = new Uint8Array(1);
        tx[0] = reg;
        return __mf.i2cWriteRead(bus, addr, tx, len);
    }

    function write(reg: number, value: number) {
        var tx = new Uint8Array(2);
        tx[0] = reg;
        tx[1] = value;
        __mf.i2cWriteRead(bus, addr, tx, 0);
    }

    function configure() {
        cal = parseCalibration(read(REG_CALIB_TP, 26), read(REG_CALIB_H, 7));
        // osrs_h x1; must precede ctrl_meas to take effect
        write(REG_CTRL_HUM, 0x01);
        // t_sb 1000 ms, IIR filter off
        write(REG_CONFIG, 5 << 5);
        // osrs_t x1, osrs_p x1, normal mode
        write(REG_CTRL_MEAS, (1 << 5) | (1 << 2) | 3);
        rt.after(50, poll);
    }

    function poll() {
        if (!cal) {
            return;
        }
        var raw: Bme280Raw;
        try {
            raw = parseRaw(read(REG_DATA, 8));
        } catch (e) {
            if (failures++ % 10 === 0) {
                rt.log("BME280 @0x" + addr.toString(16) + " read failed: " + e, 1);
            }
            return;
        }
        failures = 0;
        if (raw.adcT === 0x80000) {
            return; // no measurement yet
        }
        last = compensate(raw, cal);
        __mf.matterSet(config.tempEpId, 0x0402, 0x0000, last.centiCelsius);
        if (raw.adcH !== 0x8000) {
            __mf.matterSet(config.humidityEpId, 0x0405, 0x0000, Math.round((last.humidityQ10 * 100) / 1024));
        }
    }

    var id = read(REG_CHIP_ID, 1)[0];
    if (id !== CHIP_ID) {
        rt.log(
            "BME280 @0x" + addr.toString(16) + ": chip id 0x" + id.toString(16) + ", expected 0x60" +
                (id === 0x58 ? " (a BMP280 has no humidity sensor)" : ""),
            1,
        );
    } else {
        write(REG_RESET, RESET_WORD);
        // NVM copy after reset takes up to 2 ms
        rt.after(10, configure);
        rt.every(config.pollIntervalMs, poll);
    }

    return {
        last: function () {
            return last;
        },
        poll: poll,
    };
};

export default main;
