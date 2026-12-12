/**
 * Sensirion SHT4x (SHT40/41/43/45) driver (runs on the device). Commands, timing, CRC and conversion formulas from the
 * SHT4x datasheet: §4.4 commands, §4.5 CRC-8 (poly 0x31, init 0xFF), §4.6 conversion to physical values.
 *
 * ES5-compatible: no classes, Map/Set, spread or BigInt.
 */

import type { DeviceModuleMain, DeviceModuleRuntime } from "@matterforge/sdk/device-runtime";

export interface Sht4xConfig {
    busId: number;
    addr: number;
    tempEpId: number;
    humidityEpId: number;
    pollIntervalMs: number;
    /** Measurement command: 0xFD high, 0xF6 medium, 0xE0 low repeatability. */
    command: number;
}

export interface Sht4xReading {
    celsius: number;
    humidity: number;
}

export var CMD_MEASURE_HIGH = 0xfd;
export var CMD_MEASURE_MEDIUM = 0xf6;
export var CMD_MEASURE_LOW = 0xe0;
export var CMD_READ_SERIAL = 0x89;
export var CMD_SOFT_RESET = 0x94;

/** Max measurement duration in ms per command (datasheet Table 4), rounded up. */
export function measureDelayMs(command: number): number {
    return command === CMD_MEASURE_LOW ? 2 : command === CMD_MEASURE_MEDIUM ? 5 : 9;
}

/** CRC-8 over `len` bytes from `offset`: polynomial 0x31 (x^8 + x^5 + x^4 + 1), init 0xFF, no reflection. */
export function crc8(data: ArrayLike<number>, offset: number, len: number): number {
    var crc = 0xff;
    for (var i = offset; i < offset + len; i++) {
        crc ^= data[i];
        for (var bit = 0; bit < 8; bit++) {
            crc = crc & 0x80 ? ((crc << 1) ^ 0x31) & 0xff : (crc << 1) & 0xff;
        }
    }
    return crc;
}

/** Decodes a 6-byte measurement response (T msb, lsb, crc, RH msb, lsb, crc); throws on a CRC mismatch. */
export function parseMeasurement(rx: ArrayLike<number>): Sht4xReading {
    if (rx.length < 6) {
        throw new Error("SHT4x: short read (" + rx.length + " bytes)");
    }
    if (crc8(rx, 0, 2) !== rx[2]) {
        throw new Error("SHT4x: temperature CRC mismatch");
    }
    if (crc8(rx, 3, 2) !== rx[5]) {
        throw new Error("SHT4x: humidity CRC mismatch");
    }
    var st = (rx[0] << 8) | rx[1];
    var srh = (rx[3] << 8) | rx[4];
    var rh = -6 + (125 * srh) / 65535;
    return {
        celsius: -45 + (175 * st) / 65535,
        humidity: rh < 0 ? 0 : rh > 100 ? 100 : rh,
    };
}

export interface Sht4xApi {
    last(): Sht4xReading | null;
    serial(): number | null;
}

const main: DeviceModuleMain<Sht4xConfig, Sht4xApi> = function (config, rt: DeviceModuleRuntime) {
    var bus = config.busId;
    var addr = config.addr;
    var last: Sht4xReading | null = null;
    var serial: number | null = null;
    var busy = false;
    var failures = 0;

    function command(cmd: number) {
        var tx = new Uint8Array(1);
        tx[0] = cmd;
        __mf.i2cWriteRead(bus, addr, tx, 0);
    }

    function receive(len: number): Uint8Array {
        return __mf.i2cWriteRead(bus, addr, new Uint8Array(0), len);
    }

    function fail(what: string, e: unknown) {
        busy = false;
        if (failures++ % 10 === 0) {
            rt.log("SHT4x @0x" + addr.toString(16) + " " + what + ": " + e, 1);
        }
    }

    function readSerial() {
        try {
            command(CMD_READ_SERIAL);
        } catch (e) {
            fail("serial", e);
            return;
        }
        rt.after(2, function () {
            try {
                var rx = receive(6);
                if (crc8(rx, 0, 2) === rx[2] && crc8(rx, 3, 2) === rx[5]) {
                    serial = ((rx[0] << 24) >>> 0) + (rx[1] << 16) + (rx[3] << 8) + rx[4];
                    rt.log("SHT4x serial " + serial.toString(16));
                }
            } catch (e) {
                fail("serial", e);
            }
        });
    }

    function poll() {
        if (busy) {
            return;
        }
        busy = true;
        try {
            command(config.command);
        } catch (e) {
            fail("measure", e);
            return;
        }
        rt.after(measureDelayMs(config.command) + 1, function () {
            busy = false;
            try {
                last = parseMeasurement(receive(6));
            } catch (e) {
                fail("read", e);
                return;
            }
            failures = 0;
            __mf.matterSet(config.tempEpId, 0x0402, 0x0000, Math.round(last.celsius * 100));
            __mf.matterSet(config.humidityEpId, 0x0405, 0x0000, Math.round(last.humidity * 100));
        });
    }

    try {
        command(CMD_SOFT_RESET);
    } catch (e) {
        fail("reset", e);
    }
    rt.after(2, readSerial);
    rt.after(10, poll);
    rt.every(config.pollIntervalMs, poll);

    return {
        last: function () {
            return last;
        },
        serial: function () {
            return serial;
        },
    };
};

export default main;
