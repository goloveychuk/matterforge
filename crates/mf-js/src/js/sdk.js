// Embedded `@matterforge/sdk` (host-only builder DSL, evaluated by `matterforge` inside rquickjs).
// Used when no packages/sdk is found on disk. `defineDevice()` returns the DeviceBuildIR
// (DESIGN.md §2.4); nothing in this file ever runs on the ESP32.

import { clusterBySlug, clusterById, deviceTypeByName, deviceTypeById } from "mf:model";

const BUS_KINDS = ["gpio_in", "gpio_out", "i2c", "pwm", "adc", "uart", "rmt_tx", "rmt_led", "ac_dimmer"];
const MAX_U16 = 0xffff;

class BuildError extends Error {
  constructor(message) {
    super(message);
    this.name = "MatterForgeBuildError";
  }
}

const fail = (msg) => {
  throw new BuildError(msg);
};

const isPlainObject = (v) => v !== null && typeof v === "object" && Object.getPrototypeOf(v) === Object.prototype;

/** Serialize a value crossing the host→device boundary (lambda `env`, device module `config`). */
function serialize(value, path) {
  if (value === null || typeof value === "boolean" || typeof value === "string") return value;
  if (typeof value === "number") {
    if (!Number.isFinite(value)) fail(`${path}: non-finite numbers cannot be sent to the device`);
    return value;
  }
  if (typeof value === "undefined") return undefined;
  if (typeof value === "function") {
    fail(`${path}: functions cannot be captured in env — device lambdas run isolated on the ESP32`);
  }
  if (typeof value === "bigint" || typeof value === "symbol") fail(`${path}: ${typeof value} is not serializable`);
  if (value && typeof value.toJSON === "function" && value.__mfHandle) return value.toJSON();
  if (Array.isArray(value)) return value.map((v, i) => serialize(v, `${path}[${i}]`) ?? null);
  if (value instanceof Uint8Array) return Array.from(value);
  if (!isPlainObject(value)) fail(`${path}: only plain objects, arrays, primitives and endpoint/bus handles are allowed`);
  const out = {};
  for (const [k, v] of Object.entries(value)) {
    const s = serialize(v, `${path}.${k}`);
    if (s !== undefined) out[k] = s;
  }
  return out;
}

function captureLambda(fn, what) {
  if (typeof fn !== "function") fail(`${what}: expected a function (ctx, env, arg) => …`);
  const source = Function.prototype.toString.call(fn);
  if (/\{\s*\[native code\]\s*\}\s*$/.test(source)) fail(`${what}: native or bound functions cannot run on the device`);
  return source;
}

class Handle {
  constructor(dev) {
    Object.defineProperty(this, "dev", { value: dev, enumerable: false });
    Object.defineProperty(this, "__mfHandle", { value: true, enumerable: false });
  }
}

export class Bus extends Handle {
  constructor(dev, id, kind) {
    super(dev);
    this.id = id;
    this.kind = kind;
  }
  toJSON() {
    return { __mf_bus: this.id };
  }
  /** gpio_in: run `fn(ctx, env, arg)` on every debounced click. */
  onClick(env, fn) {
    if (this.kind !== "gpio_in") fail(`bus ${this.id} (${this.kind}): onClick() needs a gpio_in bus`);
    return this.dev.lambda("gpio_click", this.id, 0, env, fn);
  }
  /** uart: run `fn(ctx, env, frame)` on every received frame. */
  onFrame(env, fn) {
    if (this.kind !== "uart") fail(`bus ${this.id} (${this.kind}): onFrame() needs a uart bus`);
    return this.dev.lambda("uart_frame", this.id, 0, env, fn);
  }
}

export class Endpoint extends Handle {
  constructor(dev, ir) {
    super(dev);
    this.localId = ir.localId;
    this.slug = ir.slug;
    Object.defineProperty(this, "ir", { value: ir, enumerable: false });
  }
  toJSON() {
    return { __mf_ep: this.localId };
  }
  /** Run `fn(ctx, env, value)` whenever `cluster`/`attrId` changes on this endpoint. */
  onAttributeChange(cluster, attrId, env, fn) {
    const c = typeof cluster === "number" ? clusterById(cluster) : clusterBySlug(cluster);
    if (!c || !this.ir.clusterIds.includes(c.id)) fail(`endpoint ${this.slug}: has no cluster ${cluster}`);
    if (!Number.isInteger(attrId) || attrId < 0 || attrId > MAX_U16) fail(`endpoint ${this.slug}: bad attribute id ${attrId}`);
    return this.dev.lambda("matter_attr", this.localId, attrId, env, fn, c.id);
  }
  /** Shorthand for OnOff.OnOff (0x0006/0x0000) changes. */
  onChange(env, fn) {
    return this.onAttributeChange("on_off", 0, env, fn);
  }
}

export class DeviceModule extends Handle {
  constructor(dev, id) {
    super(dev);
    this.id = id;
  }
  toJSON() {
    return { __mf_module: this.id };
  }
}

const pinOf = (v, what) => {
  if (!Number.isInteger(v) || v < 0 || v > 254) fail(`${what}: invalid GPIO ${v}`);
  return v;
};

export class DeviceBuilder {
  constructor(meta) {
    this.meta = meta;
    this.buses = [];
    this.endpoints = [];
    this.deviceModules = [];
    this.lambdas = [];
    this.nextTimer = 1;
  }

  // ---- HAL buses -------------------------------------------------------------------------
  bus(kind, params) {
    if (!BUS_KINDS.includes(kind)) fail(`unknown bus kind ${kind}`);
    const id = this.buses.length + 1;
    if (id > 255) fail("too many buses (max 255)");
    this.buses.push({ id, kind, ...params });
    return new Bus(this, id, kind);
  }
  // Bus parameters use the canonical IR field names (packages/sdk/src/ir.ts). Pin arguments may be a
  // number or an options object with `pin`.
  gpioIn(pin, { pull = "up", activeLow, inverted, debounceMs = 30 } = {}) {
    if (typeof pin === "object") return this.gpioIn(pin.pin, pin);
    return this.bus("gpio_in", { pin: pinOf(pin, "gpioIn"), pull, debounceMs, inverted: inverted ?? activeLow ?? pull === "up" });
  }
  button(pin, opts) {
    return this.gpioIn(pin, opts);
  }
  gpioOut(pin, { inverted = false, openDrain = false, initialLevel, initial } = {}) {
    if (typeof pin === "object") return this.gpioOut(pin.pin, pin);
    return this.bus("gpio_out", { pin: pinOf(pin, "gpioOut"), inverted, openDrain, initialLevel: (initialLevel ?? initial) ? 1 : 0 });
  }
  relay(pin, opts) {
    return this.gpioOut(pin, opts);
  }
  i2c({ sda, scl, freqHz = 100000, clockStretchMs = 0 }) {
    return this.bus("i2c", { sda: pinOf(sda, "i2c.sda"), scl: pinOf(scl, "i2c.scl"), freqHz, clockStretchMs });
  }
  pwm(pin, { freqHz = 5000, resolutionBits = 13, inverted = false } = {}) {
    if (typeof pin === "object") return this.pwm(pin.pin, pin);
    return this.bus("pwm", { pin: pinOf(pin, "pwm"), freqHz, resolutionBits, inverted });
  }
  /** Leading-edge (TRIAC) AC dimmer. `DeviceBuildIR::validate` checks the pins, the value ranges and the limits across dimmers. */
  acDimmer({
    gatePin,
    zeroCrossPin,
    zeroCrossPull = "none",
    inverted = false,
    min = 0.08,
    max = 0.95,
    rampMs = 400,
    zeroOffsetUs = 0,
    startBoostMs = 0,
    startBoostPower = 0.3,
  } = {}) {
    return this.bus("ac_dimmer", {
      gatePin: pinOf(gatePin, "acDimmer.gatePin"),
      zeroCrossPin: pinOf(zeroCrossPin, "acDimmer.zeroCrossPin"),
      zeroCrossPull,
      inverted,
      min,
      max,
      rampMs,
      zeroOffsetUs,
      startBoostMs,
      startBoostPower,
    });
  }
  adc(pin, { attenuationDb = 12 } = {}) {
    if (typeof pin === "object") return this.adc(pin.pin, pin);
    if (![0, 2.5, 6, 12].includes(attenuationDb)) fail(`adc: attenuationDb must be 0, 2.5, 6 or 12`);
    return this.bus("adc", { pin: pinOf(pin, "adc"), attenuationDb });
  }
  uart({ port = 1, tx = -1, rx = -1, baud = 115200, dataBits = 8, parity = "none", stopBits = 1, frameDelimiter = -1 } = {}) {
    return this.bus("uart", { port, tx, rx, baud, dataBits, parity, stopBits, frameDelimiter });
  }
  rmtTx(pin, { resolutionHz = 1000000, carrierHz = 0 } = {}) {
    if (typeof pin === "object") return this.rmtTx(pin.pin, pin);
    return this.bus("rmt_tx", { pin: pinOf(pin, "rmtTx"), resolutionHz, carrierHz });
  }
  rmtLed(pin, { ledCount, count, chipset = "ws2812", colorOrder, order } = {}) {
    if (typeof pin === "object") return this.rmtLed(pin.pin, pin);
    return this.bus("rmt_led", { pin: pinOf(pin, "rmtLed"), ledCount: ledCount ?? count ?? 1, chipset, colorOrder: colorOrder ?? order ?? "GRB" });
  }
  ledStrip(pin, opts) {
    return this.rmtLed(pin, opts);
  }

  // ---- Matter endpoints ------------------------------------------------------------------
  endpoint({ slug, name, deviceType, clusters, features = {}, output }) {
    if (typeof slug !== "string" || !slug) fail("endpoint: `slug` is required (stable NVS key)");
    if (this.endpoints.some((e) => e.slug === slug)) fail(`endpoint: duplicate slug ${slug}`);
    const dt = typeof deviceType === "number" ? deviceTypeById(deviceType) : deviceTypeByName(deviceType);
    if (!dt && typeof deviceType !== "number") fail(`endpoint ${slug}: unknown device type ${deviceType}`);
    const slugs = clusters ?? dt?.clusters;
    if (!slugs || slugs.length === 0) fail(`endpoint ${slug}: no clusters`);
    const defs = slugs.map((s) => clusterBySlug(s) ?? fail(`endpoint ${slug}: cluster ${s} is not a v1 starter cluster`));
    for (const key of Object.keys(features)) {
      const c = defs.find((d) => d.slug === key) ?? fail(`endpoint ${slug}: features for missing cluster ${key}`);
      for (const f of features[key]) if (!c.features.includes(f)) fail(`endpoint ${slug}: ${c.name} has no feature ${f}`);
    }
    // Same as packages/sdk: an AC dimmer cannot follow the color of a color light
    const outputs = ["gpio_out", "pwm", "rmt_led", ...(defs.some((d) => d.slug === "color_control") ? [] : ["ac_dimmer"])];
    if (output && !(output instanceof Bus && outputs.includes(output.kind))) {
      fail(`endpoint ${slug}: output must be a ${outputs.slice(0, -1).join(", ")} or ${outputs.at(-1)} bus`);
    }
    const ir = {
      localId: this.endpoints.length + 1,
      slug,
      name: name ?? slug,
      deviceTypeId: dt ? dt.id : deviceType,
      deviceTypeName: dt?.name,
      clusters: defs.map((d) => d.slug),
      clusterIds: defs.map((d) => d.id),
      features: serialize(features, `endpoint ${slug}.features`),
    };
    if (output) ir.outputBusId = output.id;
    this.endpoints.push(ir);
    return new Endpoint(this, ir);
  }
  onOffLight(slug, opts = {}) {
    return this.endpoint({ ...opts, slug, deviceType: "OnOffLight" });
  }
  dimmableLight(slug, opts = {}) {
    return this.endpoint({ ...opts, slug, deviceType: "DimmableLight" });
  }
  colorLight(slug, opts = {}) {
    return this.endpoint({ ...opts, slug, deviceType: "ExtendedColorLight" });
  }
  plug(slug, opts = {}) {
    return this.endpoint({ ...opts, slug, deviceType: "OnOffPlugInUnit" });
  }
  temperatureSensor(slug, opts = {}) {
    return this.endpoint({ ...opts, slug, deviceType: "TemperatureSensor" });
  }
  humiditySensor(slug, opts = {}) {
    return this.endpoint({ ...opts, slug, deviceType: "HumiditySensor" });
  }
  occupancySensor(slug, opts = {}) {
    return this.endpoint({ ...opts, slug, deviceType: "OccupancySensor" });
  }
  genericSwitch(slug, opts = {}) {
    return this.endpoint({ ...opts, slug, deviceType: "GenericSwitch" });
  }

  // ---- Logic -----------------------------------------------------------------------------
  lambda(sourceKind, sourceId, param, env, fn, clusterId) {
    if (typeof env === "function" && fn === undefined) {
      fn = env;
      env = {};
    }
    const handlerId = this.lambdas.length + 1;
    if (handlerId > MAX_U16) fail("too many lambdas");
    const what = `lambda #${handlerId} (${sourceKind})`;
    if (!isPlainObject(env)) fail(`${what}: env must be a plain object bag, e.g. { light }`);
    this.lambdas.push({
      handlerId,
      sourceId,
      sourceKind,
      clusterId,
      param,
      env: serialize(env, `${what} env`),
      source: captureLambda(fn, what),
    });
    return handlerId;
  }
  /**
   * Run `fn(ctx, env)` every `intervalMs` milliseconds. The firmware event bus schedules
   * `timer_interval` routes in 100 ms units (route `param` = intervalMs / 100).
   */
  every(intervalMs, env, fn) {
    if (!Number.isInteger(intervalMs) || intervalMs < 100 || intervalMs % 100 !== 0 || intervalMs / 100 > MAX_U16) {
      fail(`every(): intervalMs must be a multiple of 100 ms (100..6553500), got ${intervalMs}`);
    }
    return this.lambda("timer_interval", this.nextTimer++, intervalMs / 100, env, fn);
  }
  /**
   * Bundle a `.device.ts` runtime module into logic.lbc. Its default export is called once by
   * `__mf_init` as `factory(config, ctx)`; `pollIntervalS` routes `driver_poll` to `instance.poll()`.
   */
  deviceModule(specifier, config = {}, { pollIntervalS, from } = {}) {
    const id = this.deviceModules.length + 1;
    const host = globalThis.__mf_host;
    const resolvedPath = host && typeof host.resolve === "function" ? host.resolve(String(specifier), from ?? host.deviceDir) : undefined;
    this.deviceModules.push({ id, specifier: String(specifier), resolvedPath, config: serialize(config, `deviceModule ${specifier} config`) ?? {} });
    const handle = new DeviceModule(this, id);
    if (pollIntervalS !== undefined) {
      if (!Number.isInteger(pollIntervalS) || pollIntervalS < 1 || pollIntervalS > MAX_U16) fail("pollIntervalS must be 1..65535");
      this.deviceModules[id - 1].pollIntervalS = pollIntervalS;
      this.lambda("driver_poll", id, pollIntervalS, { moduleId: id }, function (ctx, env, arg) {
        var m = ctx.driver(env.moduleId);
        if (m && typeof m.poll === "function") return m.poll(arg);
      });
    }
    return handle;
  }
  /** `addDeviceModule(specifier, config)` (packages/sdk spelling). */
  addDeviceModule(specifier, config = {}) {
    const handle = this.deviceModule(specifier, config);
    return { id: handle.id, specifier: String(specifier), toJSON: () => handle.toJSON() };
  }
  /** Apply a module: `dev.use(mod, options)` or `dev.use(mod(options))`. */
  use(mod, options = {}) {
    if (mod && mod.__mfModuleInstance) return mod.setup(this, mod.options);
    if (!mod || typeof mod.setup !== "function") fail("use(): expected a module created with defineModule()");
    return mod.setup(this, options);
  }
  /** `dev.matter.*` (packages/sdk spelling): endpoint builders taking `{ id, name, output }`. */
  get matter() {
    const ep = (deviceType) => (o = {}) => this.endpoint({ ...o, slug: o.slug ?? o.id, deviceType });
    return {
      endpoint: (o) => this.endpoint({ ...o, slug: o.slug ?? o.id }),
      onOffLight: ep("OnOffLight"),
      dimmableLight: ep("DimmableLight"),
      extendedColorLight: ep("ExtendedColorLight"),
      onOffPlugInUnit: ep("OnOffPlugInUnit"),
      temperatureSensor: ep("TemperatureSensor"),
      humiditySensor: ep("HumiditySensor"),
      occupancySensor: ep("OccupancySensor"),
      windowCovering: ep("WindowCovering"),
      fan: ep("Fan"),
      thermostat: ep("Thermostat"),
      doorLock: ep("DoorLock"),
      electricalPowerSensor: ep("ElectricalSensor"),
      genericSwitch: ep("GenericSwitch"),
    };
  }

  build() {
    const { name, bridge = true } = this.meta;
    let board = this.meta.board ?? "esp32c6-devkit";
    if (board && typeof board === "object") board = board.id ?? board.name ?? "esp32c6-devkit";
    // the ESP32-H2 has no Wi-Fi: its default radio is thread
    const radio = this.meta.radio ?? (String(board).startsWith("esp32h2") ? "thread" : "wifi");
    if (typeof name !== "string" || !name) fail("defineDevice: `name` is required");
    return {
      schemaVersion: 1,
      name,
      board,
      radio,
      bridge,
      buses: this.buses,
      endpoints: this.endpoints,
      deviceModules: this.deviceModules,
      lambdas: this.lambdas,
    };
  }
}

/**
 * `export default defineDevice({ name, board, radio, bridge }, (dev) => { … })` → DeviceBuildIR.
 * The callback may also be passed as `meta.setup`.
 */
export function defineDevice(meta, setup) {
  if (typeof meta === "function") [meta, setup] = [{}, meta];
  setup = setup ?? meta.setup;
  const dev = new DeviceBuilder(meta);
  if (typeof setup === "function") setup(dev);
  return dev.build();
}

/**
 * Composable npm-style module: `export default defineModule((dev, options) => …)`. Use it as
 * `dev.use(mod, options)` or, like packages/sdk, `dev.use(mod(options))`.
 */
export function defineModule(setup, name) {
  if (typeof setup !== "function") fail("defineModule: expected (dev, options) => …");
  const factory = (options = {}) => ({ __mfModuleInstance: true, setup, options });
  factory.__mfModule = true;
  factory.setup = setup;
  factory.moduleName = name;
  return factory;
}

/** Board descriptors (packages/sdk spelling: `board: boards.esp32c6_devkit`). */
export const boards = {
  esp32c6_devkit: "esp32c6-devkit",
  esp32c3_devkit: "esp32c3-devkit",
  esp32h2_devkit: "esp32h2-devkit",
};

export { BuildError };
export default { defineDevice, defineModule, boards };
