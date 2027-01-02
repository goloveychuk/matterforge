/**
 * Infrared air conditioner driver (runs on the device): mirrors a Matter Thermostat endpoint onto IR frames sent with
 * `__mf.rmtTxPulses` (marks positive, spaces negative, in µs). For ACs whose remotes send one code per key in the NEC
 * protocol: a 9 ms leader, then 32 bits LSB first: address, ~address, command, ~command.
 *
 * ES5-compatible: no classes, Map/Set, spread or BigInt.
 */

import type { DeviceModuleMain, DeviceModuleRuntime } from "../device-runtime.ts";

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
    nec: NecCodes;
    minC: number;
    maxC: number;
}

/** Matter Thermostat SystemMode values the driver maps. */
var MODE_OFF = 0;
var MODE_AUTO = 1;
export var MODE_HEAT = 4;
var MODE_FAN_ONLY = 7;
var MODE_DRY = 8;

var CARRIER_HZ = 38000;

var NEC_LEADER_MARK = 9000;
var NEC_LEADER_SPACE = 4500;
var NEC_BIT_MARK = 560;
var NEC_ZERO_SPACE = 560;
var NEC_ONE_SPACE = 1690;

/** One NEC frame: 67 durations (leader, 32 bits, stop mark). */
export function necPulses(address: number, command: number): Int32Array {
    var out: number[] = [NEC_LEADER_MARK, -NEC_LEADER_SPACE];
    var bytes = [address & 0xff, ~address & 0xff, command & 0xff, ~command & 0xff];
    for (var i = 0; i < 4; i++) {
        for (var bit = 0; bit < 8; bit++) {
            out.push(NEC_BIT_MARK, -((bytes[i] >> bit) & 1 ? NEC_ONE_SPACE : NEC_ZERO_SPACE));
        }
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

function toInt32(values: number[]): Int32Array {
    var out = new Int32Array(values.length);
    for (var i = 0; i < values.length; i++) {
        out[i] = values[i];
    }
    return out;
}

export interface IrAcApi {
    /** Schedules a transmission of the Thermostat's current mode and setpoint (coalesced over 300 ms). */
    sync(): void;
    /** Transmits immediately. */
    send(systemMode: number, setpointC: number): void;
}

/** Frames to send for a state. */
function framesFor(config: IrAcConfig, systemMode: number, setpointC: number): Int32Array[] {
    var t = Math.round(setpointC < config.minC ? config.minC : setpointC > config.maxC ? config.maxC : setpointC);
    var nec = config.nec;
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
        rt.log("IR mode " + systemMode + " setpoint " + setpointC + " C");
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
