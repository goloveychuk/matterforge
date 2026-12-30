/**
 * Device-side lambda runtime: turns IR `env` references into endpoint/bus proxies over `__mf`, provides `ctx`, timers
 * and the device module registry, and dispatches handler IDs. `crates/mf-js` bundles it into `runtime.es5.js`:
 *
 *     var rt = createRuntime(__mf, ENDPOINTS, BUSES);
 *     var d = createDispatcher(rt, [{ handlerId: 1, env: {...}, fn: <lambda source> }], [{ id: 1, config: {...}, main: <default export> }]);
 *     globalThis.__mf_init = d.init;
 *     globalThis.__mf_dispatch = d.dispatch;
 *
 * Written in ES5-compatible TypeScript: no classes, spread, for-of, Map/Set or Promise.
 */

import type {
    DeviceCtx,
    DeviceModuleMain,
    DeviceModuleRuntime,
    KvStore,
    LogLevel,
    MatterCommandArg,
    MatterValue,
    MfHost,
    TimerId,
} from "../device-runtime.js";

export interface RuntimeEndpoint {
    localId: number;
    deviceTypeId: number;
}

export interface RuntimeBus {
    id: number;
    kind: string;
    /** `rmt_led` only. */
    ledCount?: number;
}

export interface RuntimeLambda {
    handlerId: number;
    env: { [key: string]: unknown };
    fn: (ctx: DeviceCtx, env: any, arg: unknown) => void;
}

export interface RuntimeModule {
    id: number;
    config: unknown;
    main: DeviceModuleMain<any, unknown>;
}

export interface Runtime {
    readonly mf: MfHost;
    hydrate(env: { [key: string]: unknown }): { [key: string]: unknown };
    ctxFor(handlerId: number): DeviceCtx;
    moduleRuntime(moduleId: number): DeviceModuleRuntime;
    setDriver(moduleId: number, api: unknown): void;
    /** Handles `__mf_dispatch(0, timerId)`. */
    fireTimer(timerId: TimerId): void;
}

export interface Dispatcher {
    init(): void;
    dispatch(handlerId: number, arg: unknown): void;
}

const LOG_INFO: LogLevel = 2;
const LOG_ERROR: LogLevel = 0;

function toBytes(data: ArrayLike<number> | string): Uint8Array {
    var out: Uint8Array;
    var i: number;
    if (typeof data === "string") {
        out = new Uint8Array(data.length);
        for (i = 0; i < data.length; i++) {
            out[i] = data.charCodeAt(i) & 0xff;
        }
        return out;
    }
    if (data instanceof Uint8Array) {
        return data;
    }
    out = new Uint8Array(data.length);
    for (i = 0; i < data.length; i++) {
        out[i] = data[i] & 0xff;
    }
    return out;
}

function round(value: number): number {
    return Math.round(value);
}

function clamp(value: number, min: number, max: number): number {
    return value < min ? min : value > max ? max : value;
}

function scaled(value: MatterValue, divisor: number): number | null {
    return typeof value === "number" ? value / divisor : null;
}

function unscaled(value: number | null, factor: number): number | null {
    return value === null || value === undefined ? null : round(value * factor);
}

export function createRuntime(mf: MfHost, endpoints: RuntimeEndpoint[], buses: RuntimeBus[]): Runtime {
    var timers: { [id: number]: { fn: () => void; repeat: boolean } } = {};
    var nextTimer = 1;
    var drivers: { [moduleId: number]: unknown } = {};
    var states: { [handlerId: number]: { [key: string]: unknown } } = {};
    var proxies: { [key: string]: unknown } = {};

    function addTimer(ms: number, fn: () => void, repeat: boolean): TimerId {
        var id = nextTimer;
        nextTimer = nextTimer >= 0x7fffffff ? 1 : nextTimer + 1;
        timers[id] = { fn: fn, repeat: repeat };
        if (repeat) {
            mf.every(ms, id);
        } else {
            mf.after(ms, id);
        }
        return id;
    }

    function clearTimer(id: TimerId | null | undefined) {
        if (id === null || id === undefined || !timers[id]) {
            return;
        }
        delete timers[id];
        mf.clearTimer(id);
    }

    var kv: KvStore = {
        get: function (key) {
            return mf.kvGet(key);
        },
        set: function (key, value) {
            mf.kvSet(key, String(value));
        },
        getNumber: function (key, fallback) {
            var raw = mf.kvGet(key);
            var n = raw === null ? NaN : parseFloat(raw);
            return isNaN(n) ? fallback : n;
        },
        setNumber: function (key, value) {
            mf.kvSet(key, String(value));
        },
    };

    var matter = {
        get: function (ep: number, cluster: number, attr: number) {
            return mf.matterGet(ep, cluster, attr);
        },
        set: function (ep: number, cluster: number, attr: number, value: MatterValue) {
            mf.matterSet(ep, cluster, attr, value);
        },
        invoke: function (ep: number, cluster: number, cmd: number, arg?: MatterCommandArg) {
            mf.matterInvoke(ep, cluster, cmd, arg === undefined ? null : arg);
        },
    };

    function endpointProxy(localId: number): unknown {
        var ep: RuntimeEndpoint | undefined;
        for (var i = 0; i < endpoints.length; i++) {
            if (endpoints[i].localId === localId) {
                ep = endpoints[i];
            }
        }
        if (!ep) {
            throw new Error("unknown endpoint " + localId);
        }
        var id = localId;
        var p: { [key: string]: unknown } = { localId: id };
        var get = function (cluster: number, attr: number) {
            return mf.matterGet(id, cluster, attr);
        };
        var set = function (cluster: number, attr: number, value: MatterValue) {
            mf.matterSet(id, cluster, attr, value);
        };
        var invoke = function (cluster: number, cmd: number, arg: MatterCommandArg) {
            mf.matterInvoke(id, cluster, cmd, arg);
        };
        switch (ep.deviceTypeId) {
            case 0x010d: // ExtendedColorLight
                p.setHueSat = function (hue: number, saturation: number, t?: number) {
                    invoke(0x0300, 0x06, {
                        hue: clamp(round(hue), 0, 254),
                        saturation: clamp(round(saturation), 0, 254),
                        transitionTime: t || 0,
                        optionsMask: 0,
                        optionsOverride: 0,
                    });
                };
                p.setXy = function (x: number, y: number, t?: number) {
                    invoke(0x0300, 0x07, {
                        colorX: clamp(round(x * 65536), 0, 0xfeff),
                        colorY: clamp(round(y * 65536), 0, 0xfeff),
                        transitionTime: t || 0,
                        optionsMask: 0,
                        optionsOverride: 0,
                    });
                };
                p.setColorTemp = function (mireds: number, t?: number) {
                    invoke(0x0300, 0x0a, {
                        colorTemperatureMireds: clamp(round(mireds), 1, 0xfeff),
                        transitionTime: t || 0,
                        optionsMask: 0,
                        optionsOverride: 0,
                    });
                };
            // falls through
            case 0x0101: // DimmableLight
                p.level = function () {
                    return get(0x0008, 0x0000) || 0;
                };
                p.setLevel = function (level: number, t?: number) {
                    invoke(0x0008, 0x04, {
                        level: clamp(round(level), 1, 254),
                        transitionTime: t || 0,
                        optionsMask: 0,
                        optionsOverride: 0,
                    });
                };
            // falls through
            case 0x0100: // OnOffLight
                p.isOn = function () {
                    return !!get(0x0006, 0x0000);
                };
                p.setOn = function (on: boolean) {
                    invoke(0x0006, on ? 0x01 : 0x00, null);
                };
                p.toggle = function () {
                    invoke(0x0006, 0x02, null);
                };
                break;
            case 0x0302: // TemperatureSensor
            case 0x0307: // HumiditySensor
                var cluster = ep.deviceTypeId === 0x0302 ? 0x0402 : 0x0405;
                p.get = function () {
                    return scaled(get(cluster, 0x0000), 100);
                };
                p.set = function (value: number | null) {
                    set(cluster, 0x0000, unscaled(value, 100));
                };
                break;
            case 0x0107: // OccupancySensor
                p.isOccupied = function () {
                    return ((get(0x0406, 0x0000) as number) & 1) === 1;
                };
                p.set = function (occupied: boolean) {
                    set(0x0406, 0x0000, occupied ? 1 : 0);
                };
                break;
            case 0x0202: // WindowCovering
                p.open = function () {
                    invoke(0x0102, 0x00, null);
                };
                p.close = function () {
                    invoke(0x0102, 0x01, null);
                };
                p.stop = function () {
                    invoke(0x0102, 0x02, null);
                };
                p.goTo = function (percent: number) {
                    invoke(0x0102, 0x05, { liftPercent100thsValue: clamp(round(percent * 100), 0, 10000) });
                };
                p.position = function () {
                    return scaled(get(0x0102, 0x000e), 100);
                };
                p.setPosition = function (percent: number) {
                    set(0x0102, 0x000e, clamp(round(percent * 100), 0, 10000));
                };
                break;
            case 0x002b: // Fan
                p.percent = function () {
                    return get(0x0202, 0x0003) || 0;
                };
                p.setPercent = function (percent: number) {
                    set(0x0202, 0x0002, clamp(round(percent), 0, 100));
                };
                p.setMode = function (mode: number) {
                    set(0x0202, 0x0000, mode);
                };
                break;
            case 0x0301: // Thermostat
                p.localTemperature = function () {
                    return scaled(get(0x0201, 0x0000), 100);
                };
                p.setLocalTemperature = function (celsius: number | null) {
                    set(0x0201, 0x0000, unscaled(celsius, 100));
                };
                p.systemMode = function () {
                    return get(0x0201, 0x001c) || 0;
                };
                p.setSystemMode = function (mode: number) {
                    set(0x0201, 0x001c, mode);
                };
                p.coolingSetpoint = function () {
                    return scaled(get(0x0201, 0x0011), 100);
                };
                p.heatingSetpoint = function () {
                    return scaled(get(0x0201, 0x0012), 100);
                };
                p.setCoolingSetpoint = function (celsius: number) {
                    set(0x0201, 0x0011, round(celsius * 100));
                };
                p.setHeatingSetpoint = function (celsius: number) {
                    set(0x0201, 0x0012, round(celsius * 100));
                };
                break;
            case 0x000a: // DoorLock
                p.isLocked = function () {
                    return get(0x0101, 0x0000) === 1;
                };
                p.lock = function () {
                    invoke(0x0101, 0x00, null);
                };
                p.unlock = function () {
                    invoke(0x0101, 0x01, null);
                };
                p.setLockState = function (state: number) {
                    set(0x0101, 0x0000, state);
                };
                break;
            case 0x0510: // ElectricalSensor
                p.power = function () {
                    return scaled(get(0x0090, 0x0008), 1000);
                };
                p.setPower = function (watts: number | null) {
                    set(0x0090, 0x0008, unscaled(watts, 1000));
                };
                p.setVoltage = function (volts: number | null) {
                    set(0x0090, 0x0004, unscaled(volts, 1000));
                };
                p.setCurrent = function (amps: number | null) {
                    set(0x0090, 0x0005, unscaled(amps, 1000));
                };
                break;
            case 0x000f: // GenericSwitch
                p.position = function () {
                    return get(0x003b, 0x0001) || 0;
                };
                p.setPosition = function (position: number) {
                    set(0x003b, 0x0001, position);
                };
                p.press = function () {
                    set(0x003b, 0x0001, 1);
                };
                p.release = function () {
                    set(0x003b, 0x0001, 0);
                };
                break;
        }
        return p;
    }

    function busProxy(busId: number): unknown {
        var bus: RuntimeBus | undefined;
        for (var i = 0; i < buses.length; i++) {
            if (buses[i].id === busId) {
                bus = buses[i];
            }
        }
        if (!bus) {
            throw new Error("unknown bus " + busId);
        }
        var id = busId;
        var p: { [key: string]: unknown } = { busId: id };
        switch (bus.kind) {
            case "gpio_in":
                p.read = function () {
                    return mf.gpioRead(id);
                };
                break;
            case "gpio_out":
                p.read = function () {
                    return mf.gpioRead(id);
                };
                p.write = function (level: number | boolean) {
                    mf.gpioWrite(id, level ? 1 : 0);
                };
                break;
            case "i2c":
                p.writeRead = function (addr: number, tx: ArrayLike<number>, rxLen: number) {
                    return mf.i2cWriteRead(id, addr, toBytes(tx), rxLen);
                };
                p.write = function (addr: number, tx: ArrayLike<number>) {
                    mf.i2cWriteRead(id, addr, toBytes(tx), 0);
                };
                p.read = function (addr: number, rxLen: number) {
                    return mf.i2cWriteRead(id, addr, new Uint8Array(0), rxLen);
                };
                break;
            case "pwm":
            case "ac_dimmer":
                p.set = function (duty: number) {
                    mf.pwmSet(id, round(clamp(duty, 0, 1) * 65536));
                };
                break;
            case "adc":
                p.readMv = function () {
                    return mf.adcReadMv(id);
                };
                break;
            case "uart":
                p.write = function (data: ArrayLike<number> | string) {
                    mf.uartWrite(id, toBytes(data));
                };
                p.read = function () {
                    return mf.uartRead(id);
                };
                break;
            case "rmt_tx":
                p.send = function (pulses: ArrayLike<number>, carrierHz: number) {
                    var out = new Int32Array(pulses.length);
                    for (var j = 0; j < pulses.length; j++) {
                        out[j] = pulses[j];
                    }
                    mf.rmtTxPulses(id, out, carrierHz);
                };
                break;
            case "rmt_led":
                p.write = function (rgb: ArrayLike<number>) {
                    mf.rmtWriteLeds(id, toBytes(rgb));
                };
                p.fill = function (r: number, g: number, b: number) {
                    var count = (bus as RuntimeBus).ledCount || 1;
                    var out = new Uint8Array(count * 3);
                    for (var j = 0; j < count; j++) {
                        out[j * 3] = r;
                        out[j * 3 + 1] = g;
                        out[j * 3 + 2] = b;
                    }
                    mf.rmtWriteLeds(id, out);
                };
                break;
        }
        return p;
    }

    function hydrate(env: { [key: string]: unknown }) {
        var out: { [key: string]: unknown } = {};
        for (var key in env) {
            if (!Object.prototype.hasOwnProperty.call(env, key)) {
                continue;
            }
            var value = env[key] as { __mf_ep?: number; __mf_bus?: number } | null;
            if (value !== null && typeof value === "object" && typeof value.__mf_ep === "number") {
                var epKey = "e" + value.__mf_ep;
                out[key] = proxies[epKey] || (proxies[epKey] = endpointProxy(value.__mf_ep));
            } else if (value !== null && typeof value === "object" && typeof value.__mf_bus === "number") {
                var busKey = "b" + value.__mf_bus;
                out[key] = proxies[busKey] || (proxies[busKey] = busProxy(value.__mf_bus));
            } else {
                out[key] = value;
            }
        }
        return out;
    }

    function log(prefix: string, msg: string, level?: LogLevel) {
        mf.log(level === undefined ? LOG_INFO : level, prefix + msg);
    }

    function ctxFor(handlerId: number): DeviceCtx {
        var state = states[handlerId] || (states[handlerId] = {});
        var prefix = "[h" + handlerId + "] ";
        return {
            log: function (msg, level) {
                log(prefix, String(msg), level);
            },
            nowMs: function () {
                return mf.nowMs();
            },
            after: function (ms, fn) {
                return addTimer(ms, fn, false);
            },
            every: function (ms, fn) {
                return addTimer(ms, fn, true);
            },
            clearTimer: clearTimer,
            kv: kv,
            state: state,
            i2c: function (bus, addr, tx, rxLen) {
                return mf.i2cWriteRead(bus.busId, addr, toBytes(tx), rxLen);
            },
            driver: function (moduleId) {
                return drivers[moduleId] as any;
            },
            matter: matter,
        };
    }

    function moduleRuntime(moduleId: number): DeviceModuleRuntime {
        var prefix = "[m" + moduleId + "] ";
        return {
            moduleId: moduleId,
            log: function (msg, level) {
                log(prefix, String(msg), level);
            },
            after: function (ms, fn) {
                return addTimer(ms, fn, false);
            },
            every: function (ms, fn) {
                return addTimer(ms, fn, true);
            },
            clearTimer: clearTimer,
        };
    }

    function fireTimer(timerId: TimerId) {
        var timer = timers[timerId];
        if (!timer) {
            return;
        }
        if (!timer.repeat) {
            delete timers[timerId];
        }
        try {
            timer.fn();
        } catch (e) {
            mf.log(LOG_ERROR, "timer " + timerId + " failed: " + e);
        }
    }

    return {
        mf: mf,
        hydrate: hydrate,
        ctxFor: ctxFor,
        moduleRuntime: moduleRuntime,
        setDriver: function (moduleId, api) {
            drivers[moduleId] = api;
        },
        fireTimer: fireTimer,
    };
}

export function createDispatcher(rt: Runtime, lambdas: RuntimeLambda[], modules: RuntimeModule[]): Dispatcher {
    var handlers: { [handlerId: number]: { fn: RuntimeLambda["fn"]; env: unknown; ctx: DeviceCtx } } = {};
    var ready = false;

    function init() {
        if (ready) {
            return;
        }
        ready = true;
        for (var i = 0; i < modules.length; i++) {
            var mod = modules[i];
            try {
                rt.setDriver(mod.id, mod.main(mod.config, rt.moduleRuntime(mod.id)));
            } catch (e) {
                rt.mf.log(LOG_ERROR, "[m" + mod.id + "] init failed: " + e);
            }
        }
        for (var j = 0; j < lambdas.length; j++) {
            var l = lambdas[j];
            handlers[l.handlerId] = { fn: l.fn, env: rt.hydrate(l.env), ctx: rt.ctxFor(l.handlerId) };
        }
    }

    function dispatch(handlerId: number, arg: unknown) {
        if (!ready) {
            init();
        }
        if (handlerId === 0) {
            rt.fireTimer(arg as number);
            return;
        }
        var h = handlers[handlerId];
        if (!h) {
            rt.mf.log(LOG_ERROR, "no handler " + handlerId);
            return;
        }
        try {
            h.fn(h.ctx, h.env, arg);
        } catch (e) {
            rt.mf.log(LOG_ERROR, "[h" + handlerId + "] " + e);
        }
    }

    return { init: init, dispatch: dispatch };
}
