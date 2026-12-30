/**
 * Host-side simulator: runs a DeviceBuildIR's lambdas and device modules against an in-memory `__mf`, with the same
 * runtime (`runtime.device.ts`) the device uses. Meant for unit tests of lambdas and drivers.
 */

import type { DeviceModuleMain, MatterCommandArg, MatterValue, MfHost } from "./device-runtime.js";
import { linkedOutputs, type DeviceBuildIR, type LambdaIR } from "./ir.ts";
import { createDispatcher, createRuntime, type Dispatcher } from "./runtime/runtime.device.ts";

export interface MfCall {
    fn: keyof MfHost;
    args: unknown[];
}

export interface MockMf extends MfHost {
    readonly calls: MfCall[];
    readonly logs: { level: number; msg: string }[];
    readonly kv: Map<string, string>;
    /** Shadow attribute cache, keyed `${ep}/${cluster}/${attr}`. */
    readonly attributes: Map<string, MatterValue>;
    /** Pending timers by ID. */
    readonly timers: Map<number, { dueMs: number; intervalMs?: number }>;
    /** Simulated clock; advanced by `Simulation.advance`. */
    now: number;
    /** Answers `i2cWriteRead`; defaults to empty reads. */
    i2c?: (busId: number, addr: number, tx: Uint8Array, rxLen: number) => Uint8Array;
    gpioLevels: Map<number, 0 | 1>;
    /**
     * Output brightness (or duty) 0..1 of each pwm and ac_dimmer bus, by bus ID. Written by `pwmSet` and, for the
     * `output` of an endpoint, by the OnOff and CurrentLevel link the firmware runs (set up by `simulate`).
     */
    readonly brightness: Map<number, number>;
    /** Called whenever a stored attribute value changes (the firmware's EventBus `matter_attr` events). */
    onAttributeChange?: (ep: number, cluster: number, attr: number, value: MatterValue) => void;
    /** Stores an attribute value, notifying `onAttributeChange` if it changed. */
    store(ep: number, cluster: number, attr: number, value: MatterValue): void;
}

const attrKey = (ep: number, cluster: number, attr: number) => `${ep}/${cluster}/${attr}`;

/** An in-memory `__mf` that records every call and applies basic OnOff/LevelControl/DoorLock command semantics. */
export function createMockMf(): MockMf {
    const mf: MockMf = {
        calls: [],
        logs: [],
        kv: new Map(),
        attributes: new Map(),
        timers: new Map(),
        gpioLevels: new Map(),
        brightness: new Map(),
        now: 0,
        log(level, msg) {
            record("log", level, msg);
            mf.logs.push({ level, msg });
        },
        nowMs() {
            return mf.now;
        },
        after(delayMs, timerId) {
            record("after", delayMs, timerId);
            mf.timers.set(timerId, { dueMs: mf.now + delayMs });
        },
        every(intervalMs, timerId) {
            record("every", intervalMs, timerId);
            mf.timers.set(timerId, { dueMs: mf.now + intervalMs, intervalMs });
        },
        clearTimer(timerId) {
            record("clearTimer", timerId);
            mf.timers.delete(timerId);
        },
        gpioRead(busId) {
            return mf.gpioLevels.get(busId) ?? 0;
        },
        gpioWrite(busId, level) {
            record("gpioWrite", busId, level);
            mf.gpioLevels.set(busId, level);
        },
        i2cWriteRead(busId, addr, tx, rxLen) {
            record("i2cWriteRead", busId, addr, Array.from(tx), rxLen);
            return mf.i2c ? mf.i2c(busId, addr, tx, rxLen) : new Uint8Array(rxLen);
        },
        pwmSet(busId, dutyQ16) {
            record("pwmSet", busId, dutyQ16);
            mf.brightness.set(busId, dutyQ16 >= 65535 ? 1 : Math.max(dutyQ16, 0) / 65536);
        },
        adcReadMv(busId) {
            record("adcReadMv", busId);
            return 0;
        },
        uartWrite(busId, data) {
            record("uartWrite", busId, Array.from(data));
        },
        uartRead() {
            return new Uint8Array(0);
        },
        rmtTxPulses(busId, pulses, carrierHz) {
            record("rmtTxPulses", busId, Array.from(pulses), carrierHz);
        },
        rmtWriteLeds(busId, rgb) {
            record("rmtWriteLeds", busId, Array.from(rgb));
        },
        kvGet(key) {
            return mf.kv.get(key) ?? null;
        },
        kvSet(key, value) {
            record("kvSet", key, value);
            mf.kv.set(key, value);
        },
        store(ep, cluster, attr, value) {
            const key = attrKey(ep, cluster, attr);
            const changed = mf.attributes.get(key) !== value;
            mf.attributes.set(key, value);
            if (changed) {
                mf.onAttributeChange?.(ep, cluster, attr, value);
            }
        },
        matterSet(ep, cluster, attr, value) {
            record("matterSet", ep, cluster, attr, value);
            mf.store(ep, cluster, attr, value);
        },
        matterGet(ep, cluster, attr) {
            return mf.attributes.get(attrKey(ep, cluster, attr)) ?? null;
        },
        matterInvoke(ep, cluster, cmd, arg: MatterCommandArg) {
            record("matterInvoke", ep, cluster, cmd, arg);
            if (cluster === 0x0006) {
                const on = mf.matterGet(ep, 0x0006, 0x0000) === true;
                mf.store(ep, 0x0006, 0x0000, cmd === 0x02 ? !on : cmd === 0x01);
            } else if (cluster === 0x0008 && arg && typeof arg === "object" && typeof arg.level === "number") {
                mf.store(ep, 0x0008, 0x0000, arg.level);
                mf.store(ep, 0x0006, 0x0000, arg.level > 1);
            } else if (cluster === 0x0101 && (cmd === 0x00 || cmd === 0x01)) {
                mf.store(ep, 0x0101, 0x0000, cmd === 0x00 ? 1 : 2);
            }
        },
    };
    function record(fn: keyof MfHost, ...args: unknown[]) {
        mf.calls.push({ fn, args });
    }
    return mf;
}

export interface Simulation {
    readonly mf: MockMf;
    readonly dispatcher: Dispatcher;
    /** Dispatches every `gpio_click` lambda of a gpio_in bus. */
    click(busId: number, clicks?: number): void;
    /** Stores a raw attribute value (as a Matter write or hardware report) and dispatches the lambdas watching it. */
    setAttribute(localId: number, clusterId: number, attrId: number, raw: MatterValue): void;
    /** Advances the clock, firing runtime timers and `timer_interval` lambdas in due order. */
    advance(ms: number): void;
}

/**
 * Loads `ir` into a fresh runtime. `modules` maps each `deviceModules[].specifier` to the module's default export.
 */
export function simulate(
    ir: DeviceBuildIR,
    options: { modules?: Record<string, DeviceModuleMain<any, unknown>>; mf?: MockMf } = {},
): Simulation {
    const mf = options.mf ?? createMockMf();
    const rt = createRuntime(mf, ir.endpoints, ir.buses);
    const lambdas = ir.lambdas.map(l => ({
        handlerId: l.handlerId,
        env: l.env,
        fn: new Function(`return (${l.source});`)() as (ctx: unknown, env: unknown, arg: unknown) => void,
    }));
    const modules = ir.deviceModules.map(m => {
        const main = options.modules?.[m.specifier];
        if (!main) {
            throw new Error(`simulate(): no implementation given for device module "${m.specifier}"`);
        }
        return { id: m.id, config: m.config, main };
    });
    // Device modules call the `__mf` global, as on the device; point it at this simulation whenever it runs
    const inner = createDispatcher(rt, lambdas, modules);
    const dispatcher: Dispatcher = {
        init() {
            globalThis.__mf = mf;
            inner.init();
        },
        dispatch(handlerId, arg) {
            globalThis.__mf = mf;
            inner.dispatch(handlerId, arg);
        },
    };

    // Linked light outputs: the firmware sets them from the endpoint's attributes, before any lambda sees the change
    const links = linkedOutputs(ir);
    const driveOutput = ({ endpoint, bus }: (typeof links)[number]) => {
        const on = mf.matterGet(endpoint.localId, 0x0006, 0x0000) === true;
        const level = endpoint.clusterIds.includes(0x0008) ? mf.matterGet(endpoint.localId, 0x0008, 0x0000) : null;
        mf.brightness.set(bus.id, !on ? 0 : typeof level === "number" ? Math.min(level / 254, 1) : 1);
    };
    links.forEach(driveOutput);

    dispatcher.init();

    const intervals = ir.lambdas
        .filter(l => l.sourceKind === "timer_interval")
        .map(l => ({ lambda: l, periodMs: l.param * 100, dueMs: l.param * 100 }));

    const run = (match: (l: LambdaIR) => boolean, arg: unknown) => {
        for (const l of ir.lambdas) {
            if (match(l)) {
                dispatcher.dispatch(l.handlerId, arg);
            }
        }
    };

    // EventBus: attribute changes reach the lambdas watching the endpoint's primary cluster, up to MF_EVENT_MAX_HOPS deep
    let hops = 0;
    mf.onAttributeChange = (ep, cluster, attr, value) => {
        if ((cluster === 0x0006 || cluster === 0x0008) && attr === 0x0000) {
            links.filter(link => link.endpoint.localId === ep).forEach(driveOutput);
        }
        const endpoint = ir.endpoints.find(e => e.localId === ep);
        if (endpoint?.clusterIds[0] !== cluster || hops >= 4) {
            return;
        }
        hops++;
        try {
            run(l => l.sourceKind === "matter_attr" && l.sourceId === ep && l.param === attr, value);
        } finally {
            hops--;
        }
    };

    return {
        mf,
        dispatcher,
        click(busId, clicks = 1) {
            run(l => l.sourceKind === "gpio_click" && l.sourceId === busId, clicks);
        },
        setAttribute(localId, clusterId, attrId, raw) {
            mf.store(localId, clusterId, attrId, raw);
        },
        advance(ms) {
            const end = mf.now + ms;
            for (;;) {
                let next: { dueMs: number; fire: () => void } | undefined;
                for (const [id, timer] of mf.timers) {
                    if (timer.dueMs <= end && (!next || timer.dueMs < next.dueMs)) {
                        next = {
                            dueMs: timer.dueMs,
                            fire: () => {
                                if (timer.intervalMs) {
                                    timer.dueMs += timer.intervalMs;
                                } else {
                                    mf.timers.delete(id);
                                }
                                dispatcher.dispatch(0, id);
                            },
                        };
                    }
                }
                for (const interval of intervals) {
                    if (interval.dueMs <= end && (!next || interval.dueMs < next.dueMs)) {
                        next = {
                            dueMs: interval.dueMs,
                            fire: () => {
                                interval.dueMs += interval.periodMs;
                                dispatcher.dispatch(interval.lambda.handlerId, undefined);
                            },
                        };
                    }
                }
                if (!next) {
                    break;
                }
                mf.now = next.dueMs;
                next.fire();
            }
            mf.now = end;
        },
    };
}
