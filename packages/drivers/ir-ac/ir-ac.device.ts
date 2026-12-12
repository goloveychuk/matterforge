/**
 * Infrared air conditioner driver (runs on the device): mirrors a Matter Thermostat endpoint onto IR frames sent with
 * `__mf.rmtTxPulses` (marks positive, spaces negative, in µs at the default 1 MHz RMT resolution).
 *
 * - `nec`: NEC protocol (9 ms leader, 32 bits LSB first: address, ~address, command, ~command) with a configurable
 *   command table, for ACs whose remotes send one code per key.
 * - `daikin`: Daikin 280-bit state protocol (ARC4xx remotes): leader, then three LSB-first frames of 8, 8 and 19
 *   bytes, each ending in a sum-of-bytes checksum. Byte layout and timings follow IRremoteESP8266's `kDaikin`.
 *
 * ES5-compatible: no classes, Map/Set, spread or BigInt.
 */

import type { DeviceModuleMain, DeviceModuleRuntime } from "@matterforge/sdk/device-runtime";

export interface NecCodes {
    /** NEC address byte. */
    address: number;
    off: number;
    cool: number;
    heat: number;
    auto?: number;
    fan?: number;
    dry?: number;
    /** Command for `minC`; `minC + n` °C sends `tempBase + n`. */
    tempBase: number;
}

export interface IrAcConfig {
    busId: number;
    epId: number;
    protocol: "nec" | "daikin";
    nec?: NecCodes;
    minC: number;
    maxC: number;
}

/** Matter Thermostat SystemMode values the driver maps. */
export var MODE_OFF = 0;
export var MODE_AUTO = 1;
export var MODE_COOL = 3;
export var MODE_HEAT = 4;
export var MODE_FAN_ONLY = 7;
export var MODE_DRY = 8;

export var CARRIER_HZ = 38000;

/* ---------------------------------------------------------------- NEC ---------------------------------------------------------------- */

export var NEC_LEADER_MARK = 9000;
export var NEC_LEADER_SPACE = 4500;
export var NEC_BIT_MARK = 560;
export var NEC_ZERO_SPACE = 560;
export var NEC_ONE_SPACE = 1690;

function pushByteLsbFirst(out: number[], byte: number, mark: number, zero: number, one: number) {
    for (var bit = 0; bit < 8; bit++) {
        out.push(mark);
        out.push(-((byte >> bit) & 1 ? one : zero));
    }
}

/** One NEC frame: 67 durations (leader, 32 bits, stop mark). */
export function necPulses(address: number, command: number): Int32Array {
    var out: number[] = [NEC_LEADER_MARK, -NEC_LEADER_SPACE];
    var bytes = [address & 0xff, ~address & 0xff, command & 0xff, ~command & 0xff];
    for (var i = 0; i < 4; i++) {
        pushByteLsbFirst(out, bytes[i], NEC_BIT_MARK, NEC_ZERO_SPACE, NEC_ONE_SPACE);
    }
    out.push(NEC_BIT_MARK);
    return toInt32(out);
}

/** Decodes an NEC frame back to `[address, command]`, or null if it is malformed or fails the inverse check. */
export function decodeNec(pulses: ArrayLike<number>): number[] | null {
    if (pulses.length !== 67 || pulses[0] < 8000 || pulses[1] > -4000) {
        return null;
    }
    var bytes = [0, 0, 0, 0];
    for (var i = 0; i < 32; i++) {
        if (-pulses[3 + i * 2] > (NEC_ZERO_SPACE + NEC_ONE_SPACE) / 2) {
            bytes[i >> 3] |= 1 << (i & 7);
        }
    }
    if ((bytes[0] ^ bytes[1]) !== 0xff || (bytes[2] ^ bytes[3]) !== 0xff) {
        return null;
    }
    return [bytes[0], bytes[2]];
}

/* -------------------------------------------------------------- Daikin -------------------------------------------------------------- */

export var DAIKIN_HDR_MARK = 3650;
export var DAIKIN_HDR_SPACE = 1623;
export var DAIKIN_BIT_MARK = 428;
export var DAIKIN_ZERO_SPACE = 428;
export var DAIKIN_ONE_SPACE = 1280;
export var DAIKIN_GAP = 29000;
export var DAIKIN_LEADER_BITS = 5;
export var DAIKIN_STATE_LENGTH = 35;

/** Daikin mode nibble per Matter SystemMode. */
function daikinMode(systemMode: number): number {
    switch (systemMode) {
        case MODE_COOL:
            return 0x3;
        case MODE_HEAT:
            return 0x4;
        case MODE_FAN_ONLY:
            return 0x6;
        case MODE_DRY:
            return 0x2;
        default:
            return 0x0; // auto
    }
}

/** Sum of `state[from..to)` modulo 256. */
export function daikinChecksum(state: ArrayLike<number>, from: number, to: number): number {
    var sum = 0;
    for (var i = from; i < to; i++) {
        sum += state[i];
    }
    return sum & 0xff;
}

/** The 35-byte Daikin state for a mode and setpoint (fan auto, swing off, timers off). */
export function daikinState(systemMode: number, setpointC: number): Uint8Array {
    var s = new Uint8Array(DAIKIN_STATE_LENGTH);
    var header = [0x11, 0xda, 0x27, 0x00];
    for (var i = 0; i < 4; i++) {
        s[i] = header[i];
        s[8 + i] = header[i];
        s[16 + i] = header[i];
    }
    s[4] = 0xc5;
    s[12] = 0x42;
    // Frame 3: [21] mode << 4 | 0x08 | power, [22] temperature * 2, [24] fan auto, [27..28] timers off, [31] 0xC0
    s[21] = (daikinMode(systemMode) << 4) | 0x08 | (systemMode === MODE_OFF ? 0 : 1);
    s[22] = Math.round(setpointC * 2) & 0xff;
    s[24] = 0xa0;
    s[27] = 0x06;
    s[28] = 0x60;
    s[31] = 0xc0;
    s[7] = daikinChecksum(s, 0, 7);
    s[15] = daikinChecksum(s, 8, 15);
    s[34] = daikinChecksum(s, 16, 34);
    return s;
}

function pushDaikinFrame(out: number[], state: ArrayLike<number>, from: number, to: number, last: boolean) {
    out.push(DAIKIN_HDR_MARK, -DAIKIN_HDR_SPACE);
    for (var i = from; i < to; i++) {
        pushByteLsbFirst(out, state[i], DAIKIN_BIT_MARK, DAIKIN_ZERO_SPACE, DAIKIN_ONE_SPACE);
    }
    out.push(DAIKIN_BIT_MARK);
    if (!last) {
        out.push(-DAIKIN_GAP);
    }
}

/** Full Daikin transmission: 5-bit leader and the three frames of `state`. */
export function daikinPulses(state: ArrayLike<number>): Int32Array {
    var out: number[] = [];
    for (var i = 0; i < DAIKIN_LEADER_BITS; i++) {
        out.push(DAIKIN_BIT_MARK, -DAIKIN_ZERO_SPACE);
    }
    out.push(DAIKIN_BIT_MARK, -(DAIKIN_ZERO_SPACE + DAIKIN_GAP));
    pushDaikinFrame(out, state, 0, 8, false);
    pushDaikinFrame(out, state, 8, 16, false);
    pushDaikinFrame(out, state, 16, DAIKIN_STATE_LENGTH, true);
    return toInt32(out);
}

function toInt32(values: number[]): Int32Array {
    var out = new Int32Array(values.length);
    for (var i = 0; i < values.length; i++) {
        out[i] = values[i];
    }
    return out;
}

/* -------------------------------------------------------------- Driver -------------------------------------------------------------- */

export interface IrAcApi {
    /** Schedules a transmission of the Thermostat's current mode and setpoint (coalesced over 300 ms). */
    sync(): void;
    /** Transmits immediately. */
    send(systemMode: number, setpointC: number): void;
}

/** Frames to send for a state, per protocol. */
export function framesFor(config: IrAcConfig, systemMode: number, setpointC: number): Int32Array[] {
    var t = Math.round(setpointC < config.minC ? config.minC : setpointC > config.maxC ? config.maxC : setpointC);
    if (config.protocol === "daikin") {
        return [daikinPulses(daikinState(systemMode, t))];
    }
    var nec = config.nec as NecCodes;
    if (systemMode === MODE_OFF) {
        return [necPulses(nec.address, nec.off)];
    }
    var mode =
        systemMode === MODE_HEAT
            ? nec.heat
            : systemMode === MODE_AUTO && nec.auto !== undefined
              ? nec.auto
              : systemMode === MODE_FAN_ONLY && nec.fan !== undefined
                ? nec.fan
                : systemMode === MODE_DRY && nec.dry !== undefined
                  ? nec.dry
                  : nec.cool;
    return [necPulses(nec.address, mode), necPulses(nec.address, nec.tempBase + (t - config.minC))];
}

const main: DeviceModuleMain<IrAcConfig, IrAcApi> = function (config, rt: DeviceModuleRuntime) {
    var pending: number | null = null;

    function read(attr: number): number | null {
        var v = __mf.matterGet(config.epId, 0x0201, attr);
        return typeof v === "number" ? v : null;
    }

    function send(systemMode: number, setpointC: number) {
        var frames = framesFor(config, systemMode, setpointC);
        for (var i = 0; i < frames.length; i++) {
            __mf.rmtTxPulses(config.busId, frames[i], CARRIER_HZ);
        }
        rt.log("IR " + config.protocol + " mode " + systemMode + " setpoint " + setpointC + " C");
    }

    function flush() {
        pending = null;
        var mode = read(0x001c);
        var setpoint = read(mode === MODE_HEAT ? 0x0012 : 0x0011);
        send(mode === null ? MODE_OFF : mode, setpoint === null ? 24 : setpoint / 100);
    }

    return {
        sync: function () {
            if (pending === null) {
                pending = rt.after(300, flush);
            }
        },
        send: send,
    };
};

export default main;
