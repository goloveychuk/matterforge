// Embedded `@matterforge/sdk/runtime` (device side, bundled into runtime.es5.js when no on-disk SDK
// provides one). Same interface as packages/sdk/src/runtime/runtime.device.ts:
//
//   var rt = createRuntime(__mf, ENDPOINTS, BUSES);
//   var d = createDispatcher(rt, LAMBDAS, MODULES);
//   globalThis.__mf_init = d.init; globalThis.__mf_dispatch = d.dispatch;
//
// Log levels and value encodings follow the firmware host bindings (mf_host.c): 0 error, 1 warn,
// 2 info, 3 debug; `__mf.matterInvoke` takes a numeric argument. `__mf_dispatch(0, timerId)` fires
// runtime timers.

var LOG_ERROR = 0;
var LOG_WARN = 1;
var LOG_INFO = 2;
var LOG_DEBUG = 3;

function toBytes(data) {
  var out, i;
  if (data instanceof Uint8Array) return data;
  if (data === undefined || data === null) return new Uint8Array(0);
  if (typeof data === "string") {
    out = new Uint8Array(data.length);
    for (i = 0; i < data.length; i++) out[i] = data.charCodeAt(i) & 0xff;
    return out;
  }
  out = new Uint8Array(data.length);
  for (i = 0; i < data.length; i++) out[i] = data[i] & 0xff;
  return out;
}

function clamp(v, lo, hi) {
  return v < lo ? lo : v > hi ? hi : v;
}

function scaled(v, div) {
  return typeof v === "number" ? v / div : null;
}

function find(list, key, id) {
  for (var i = 0; i < list.length; i++) if (list[i][key] === id) return list[i];
  return undefined;
}

export function createRuntime(mf, endpoints, buses) {
  var timers = {};
  var nextTimer = 1;
  var drivers = {};
  var states = {};
  var proxies = {};

  function addTimer(ms, fn, repeat) {
    var id = nextTimer;
    nextTimer = nextTimer >= 0x7fffffff ? 1 : nextTimer + 1;
    timers[id] = { fn: fn, repeat: repeat };
    if (repeat) mf.every(ms, id);
    else mf.after(ms, id);
    return id;
  }

  function clearTimer(id) {
    if (id === null || id === undefined || !timers[id]) return;
    delete timers[id];
    mf.clearTimer(id);
  }

  var kv = {
    get: function (key) { return mf.kvGet(key); },
    set: function (key, value) { mf.kvSet(key, String(value)); },
    getNumber: function (key, fallback) {
      var raw = mf.kvGet(key);
      var n = raw === null || raw === undefined ? NaN : parseFloat(raw);
      return isNaN(n) ? fallback : n;
    },
    setNumber: function (key, value) { mf.kvSet(key, String(value)); }
  };

  var matter = {
    get: function (ep, cluster, attr) { return mf.matterGet(ep, cluster, attr); },
    set: function (ep, cluster, attr, value) { return mf.matterSet(ep, cluster, attr, value); },
    invoke: function (ep, cluster, cmd, arg) { return mf.matterInvoke(ep, cluster, cmd, arg === undefined ? null : arg); }
  };

  // Primary measured value per sensor device type: [cluster, attribute, scale].
  var SENSORS = { 0x0302: [0x0402, 0x0000, 100], 0x0307: [0x0405, 0x0000, 100], 0x0510: [0x0090, 0x0008, 1000] };

  function endpointProxy(localId) {
    var ep = find(endpoints, "localId", localId);
    if (!ep) throw new Error("unknown endpoint " + localId);
    var id = localId;
    var sensor = SENSORS[ep.deviceTypeId];
    var p = {
      id: id,
      localId: id,
      read: function (cluster, attr) { return mf.matterGet(id, cluster, attr); },
      write: function (cluster, attr, value) { return mf.matterSet(id, cluster, attr, value); },
      invoke: function (cluster, cmd, arg) { return mf.matterInvoke(id, cluster, cmd, arg === undefined ? null : arg); },
      // get(cluster, attr) / set(cluster, attr, value) are raw; get() / set(value) use the sensor's scaled value.
      get: function (cluster, attr) {
        if (arguments.length >= 2) return mf.matterGet(id, cluster, attr);
        return sensor ? scaled(mf.matterGet(id, sensor[0], sensor[1]), sensor[2]) : null;
      },
      set: function (a, b, c) {
        if (arguments.length >= 3) return mf.matterSet(id, a, b, c);
        if (!sensor) throw new Error("endpoint " + id + " has no scalar value");
        return mf.matterSet(id, sensor[0], sensor[1], a === null ? null : Math.round(a * sensor[2]));
      },
      on: function () { return mf.matterInvoke(id, 0x0006, 0x01, null); },
      off: function () { return mf.matterInvoke(id, 0x0006, 0x00, null); },
      toggle: function () { return mf.matterInvoke(id, 0x0006, 0x02, null); },
      isOn: function () { return !!mf.matterGet(id, 0x0006, 0x0000); },
      setOn: function (on) { return mf.matterInvoke(id, 0x0006, on ? 0x01 : 0x00, null); },
      level: function () { return mf.matterGet(id, 0x0008, 0x0000) || 0; },
      setLevel: function (level) { return mf.matterInvoke(id, 0x0008, 0x04, clamp(Math.round(level), 1, 254)); },
      setTemperature: function (c) { return mf.matterSet(id, 0x0402, 0x0000, Math.round(c * 100)); },
      setHumidity: function (pct) { return mf.matterSet(id, 0x0405, 0x0000, Math.round(pct * 100)); },
      setOccupied: function (o) { return mf.matterSet(id, 0x0406, 0x0000, o ? 1 : 0); },
      isOccupied: function () { return (mf.matterGet(id, 0x0406, 0x0000) & 1) === 1; },
      setPower: function (w) { return mf.matterSet(id, 0x0090, 0x0008, w === null ? null : Math.round(w * 1000)); },
      lock: function () { return mf.matterInvoke(id, 0x0101, 0x00, null); },
      unlock: function () { return mf.matterInvoke(id, 0x0101, 0x01, null); },
      open: function () { return mf.matterInvoke(id, 0x0102, 0x00, null); },
      close: function () { return mf.matterInvoke(id, 0x0102, 0x01, null); },
      stop: function () { return mf.matterInvoke(id, 0x0102, 0x02, null); }
    };
    return p;
  }

  function busProxy(busId) {
    var bus = find(buses, "id", busId);
    if (!bus) throw new Error("unknown bus " + busId);
    var id = busId;
    var level = 0;
    var p = { id: id, busId: id, kind: bus.kind };
    switch (bus.kind) {
      case "gpio_in":
        p.read = function () { return mf.gpioRead(id); };
        break;
      case "gpio_out":
        p.write = function (v) { level = v ? 1 : 0; return mf.gpioWrite(id, level); };
        p.high = function () { return p.write(1); };
        p.low = function () { return p.write(0); };
        p.toggle = function () { return p.write(!level); };
        p.read = function () { return level; };
        break;
      case "i2c":
        p.writeRead = function (addr, tx, rxLen) { return mf.i2cWriteRead(id, addr, toBytes(tx), rxLen | 0); };
        p.write = function (addr, tx) { return mf.i2cWriteRead(id, addr, toBytes(tx), 0); };
        p.read = function (addr, rxLen) { return mf.i2cWriteRead(id, addr, new Uint8Array(0), rxLen | 0); };
        p.readReg = function (addr, reg, rxLen) { return mf.i2cWriteRead(id, addr, toBytes([reg]), rxLen | 0); };
        break;
      case "pwm":
      case "ac_dimmer":
        p.set = function (duty) { return mf.pwmSet(id, Math.round(clamp(duty, 0, 1) * 65535)); };
        p.setDuty = p.set;
        break;
      case "adc":
        p.readMv = function () { return mf.adcReadMv(id); };
        break;
      case "uart":
        p.write = function (data) { return mf.uartWrite(id, toBytes(data)); };
        p.read = function () { return mf.uartRead(id); };
        break;
      case "rmt_tx":
        p.send = function (pulses, carrierHz) {
          var out = new Int32Array(pulses.length);
          for (var i = 0; i < pulses.length; i++) out[i] = pulses[i];
          return mf.rmtTxPulses(id, out, carrierHz | 0);
        };
        p.txPulses = p.send;
        break;
      case "rmt_led":
        p.write = function (rgb) { return mf.rmtWriteLeds(id, toBytes(rgb)); };
        p.writeLeds = p.write;
        p.fill = function (r, g, b) {
          var count = bus.ledCount || 1;
          var out = new Uint8Array(count * 3);
          for (var i = 0; i < count; i++) {
            out[i * 3] = r;
            out[i * 3 + 1] = g;
            out[i * 3 + 2] = b;
          }
          return mf.rmtWriteLeds(id, out);
        };
        break;
    }
    return p;
  }

  function hydrate(v) {
    var out, i, keys, key;
    if (v === null || typeof v !== "object") return v;
    if (Array.isArray(v)) {
      out = [];
      for (i = 0; i < v.length; i++) out.push(hydrate(v[i]));
      return out;
    }
    if (typeof v.__mf_ep === "number") {
      key = "e" + v.__mf_ep;
      return proxies[key] || (proxies[key] = endpointProxy(v.__mf_ep));
    }
    if (typeof v.__mf_bus === "number") {
      key = "b" + v.__mf_bus;
      return proxies[key] || (proxies[key] = busProxy(v.__mf_bus));
    }
    if (typeof v.__mf_module === "number") return drivers[v.__mf_module];
    out = {};
    keys = Object.keys(v);
    for (i = 0; i < keys.length; i++) out[keys[i]] = hydrate(v[keys[i]]);
    return out;
  }

  function logger(prefix) {
    return function (msg, level) {
      mf.log(level === undefined ? LOG_INFO : level, prefix + String(msg));
    };
  }

  function ctxFor(handlerId) {
    var state = states[handlerId] || (states[handlerId] = {});
    var log = logger("");
    return {
      handlerId: handlerId,
      log: log,
      debug: function (msg) { log(msg, LOG_DEBUG); },
      warn: function (msg) { log(msg, LOG_WARN); },
      error: function (msg) { log(msg, LOG_ERROR); },
      nowMs: function () { return mf.nowMs(); },
      after: function (ms, fn) { return addTimer(ms, fn, false); },
      every: function (ms, fn) { return addTimer(ms, fn, true); },
      clearTimer: clearTimer,
      kv: kv,
      kvGet: kv.get,
      kvSet: kv.set,
      state: state,
      matter: matter,
      i2c: function (bus, addr, tx, rxLen) { return mf.i2cWriteRead(bus.busId, addr, toBytes(tx), rxLen | 0); },
      driver: function (moduleId) { return drivers[moduleId]; },
      module: function (moduleId) { return drivers[moduleId]; }
    };
  }

  function moduleRuntime(moduleId) {
    var log = logger("");
    return {
      moduleId: moduleId,
      log: log,
      debug: function (msg) { log(msg, LOG_DEBUG); },
      warn: function (msg) { log(msg, LOG_WARN); },
      error: function (msg) { log(msg, LOG_ERROR); },
      nowMs: function () { return mf.nowMs(); },
      after: function (ms, fn) { return addTimer(ms, fn, false); },
      every: function (ms, fn) { return addTimer(ms, fn, true); },
      clearTimer: clearTimer,
      kv: kv,
      matter: matter
    };
  }

  function fireTimer(timerId) {
    var t = timers[timerId];
    if (!t) return;
    if (!t.repeat) delete timers[timerId];
    try {
      t.fn();
    } catch (e) {
      mf.log(LOG_ERROR, "timer " + timerId + " failed: " + e);
    }
  }

  return {
    mf: mf,
    hydrate: hydrate,
    ctxFor: ctxFor,
    moduleRuntime: moduleRuntime,
    setDriver: function (moduleId, api) { drivers[moduleId] = api; },
    fireTimer: fireTimer
  };
}

export function createDispatcher(rt, lambdas, modules) {
  var handlers = {};
  var ready = false;

  function init() {
    var i, m, l, api;
    if (ready) return;
    ready = true;
    for (i = 0; i < modules.length; i++) {
      m = modules[i];
      try {
        api = typeof m.main === "function" ? m.main(rt.hydrate(m.config), rt.moduleRuntime(m.id)) : m.main;
        rt.setDriver(m.id, api || {});
      } catch (e) {
        rt.mf.log(LOG_ERROR, "[m" + m.id + "] init failed: " + e);
      }
    }
    for (i = 0; i < lambdas.length; i++) {
      l = lambdas[i];
      handlers[l.handlerId] = { fn: l.fn, env: rt.hydrate(l.env), ctx: rt.ctxFor(l.handlerId) };
    }
  }

  function dispatch(handlerId, arg) {
    if (!ready) init();
    if (handlerId === 0) {
      rt.fireTimer(arg);
      return;
    }
    var h = handlers[handlerId];
    if (!h) {
      rt.mf.log(LOG_WARN, "__mf_dispatch: unknown handler " + handlerId);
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
