/**
 * Option D1 composition builder: `defineDevice`, `defineModule`, `dev.scope`, HAL bus builders and `dev.matter.*`.
 *
 * `device.ts` runs only on the host (rquickjs or Node). Everything here is synchronous plain ES2022 with no Node APIs.
 */

import { boards, MIN_FLASH_MB, type Board, type GpioOf } from "./boards.ts";
import { CLUSTERS, type ClusterFeatures, type ClusterSlug, type FeatureMap } from "./clusters.ts";
import { DEVICE_TYPES, PRIMARY_CLUSTER, type DeviceTypeKey } from "./device-types.ts";
import { callSite, MatterForgeError, MatterValidationError } from "./errors.ts";
import type {
    AcDimmerBus,
    AdcBus,
    AnyBusHandle,
    AnyEndpointHandle,
    DeviceModuleRef,
    DimmableLightHandle,
    DoorLockHandle,
    ElectricalSensorHandle,
    Env,
    ExtendedColorLightHandle,
    FanHandle,
    GenericSwitchHandle,
    GpioInBus,
    GpioOutBus,
    HumiditySensorHandle,
    I2cBus,
    Lambda,
    LambdaRef,
    OccupancySensorHandle,
    OnOffLightHandle,
    PwmBus,
    RmtLedBus,
    RmtTxBus,
    TemperatureSensorHandle,
    ThermostatAttributes,
    ThermostatHandle,
    UartBus,
    WindowCoveringHandle,
} from "./handles.ts";
import {
    IR_SCHEMA_VERSION,
    type AcDimmerBusIR,
    type BusIR,
    type BusKind,
    type DeviceBuildIR,
    type DeviceModuleIR,
    type EndpointIR,
    type JsonValue,
    type LambdaIR,
    type Pull,
    type SourceKind,
    type I2cBusIR,
    type UartBusIR,
} from "./ir.ts";
import { captureSource, HANDLE, handleInfo, serializeEnv, wrapConversion, type ValueConversion } from "./lambda.ts";
import { validateMatterIR } from "./validate.ts";

/* ------------------------------------------------------------------------------------------------------------------
 * Public API types
 * ---------------------------------------------------------------------------------------------------------------- */

export interface DeviceMeta<B extends Board> {
    /**
     * Product name shown by controllers (Matter BasicInformation ProductName), 1-32 bytes, e.g. `"Smart Plug"`. The
     * device slug (output paths, ProductID, OTA version strings) is derived from it: `"Smart Plug"` -> `"smart-plug"`.
     */
    name: string;
    board: B;
    /** One of the board's radios; default: the board's first (`"wifi"` on the C6/C3 boards, `"thread"` on the H2 board). */
    radio?: B["radios"][number];
    /** `logic.lbc` bridge_enabled flag. Default `true`. */
    bridge?: boolean;
}

export interface DeviceModule<R> {
    readonly __mfModule: true;
    readonly name: string;
    readonly setup: (dev: DeviceBuilder) => R;
}

interface BusOptions {
    /** Owner label used in conflict errors; defaults to the builder name. */
    label?: string;
}

export interface I2cOptions<P extends number = number> extends BusOptions {
    sda: P;
    scl: P;
    /** Default 100 kHz. */
    freqHz?: number;
    /** Default 150 ms. */
    clockStretchMs?: number;
}

export interface GpioInOptions<P extends number = number> extends BusOptions {
    pin: P;
    /** Default `"up"` (button to GND). */
    pull?: Pull;
    /** Default 30 ms. */
    debounceMs?: number;
    /** Default `true` for pull-up (active low), else `false`. */
    inverted?: boolean;
}

export interface GpioOutOptions<P extends number = number> extends BusOptions {
    pin: P;
    inverted?: boolean;
    openDrain?: boolean;
    initialLevel?: 0 | 1;
}

export interface PwmOptions<P extends number = number> extends BusOptions {
    pin: P;
    /** Default 1 kHz. */
    freqHz?: number;
    /** Default 13 bits. */
    resolutionBits?: number;
    inverted?: boolean;
}

/**
 * A leading-edge (TRIAC) AC dimmer module with a zero-cross output. See "AC dimmer" in the SDK README for wiring and
 * mains safety.
 */
export interface AcDimmerOptions<P extends number = number> extends BusOptions {
    /**
     * Drives the gate of the TRIAC. Fit a 10 kOhm resistor from this pin to GND: GPIOs can be pulled up during reset,
     * and the resistor keeps the lamp off until the firmware runs. Strapping, USB, console UART and on-board LED pins
     * are rejected: the resistor may not hold them low during reset.
     */
    gatePin: P;
    /** Zero-cross output of the module. Every AC dimmer of a device uses the same pin. */
    zeroCrossPin: P;
    /**
     * Power at the lowest brightness, as a fraction of the full power of a resistive load. Default 0.08. LED bulbs
     * flicker or drop out below their own minimum: raise `min` until the lamp is steady at level 1.
     */
    min?: number;
    /** Power at full brightness, 0..1 and above `min`. Default 0.95. */
    max?: number;
    /** Time of a full 0..100 % sweep: brightness changes are spread over it. 10..10000 ms, default 400 ms. */
    rampMs?: number;
    /** Gate driver is active low. Default `false`. The 10 kOhm resistor of `gatePin` then goes to 3.3 V instead of GND. */
    inverted?: boolean;
    /** Internal pull of the zero-cross pin, for modules with an open-collector output. Default `"none"`. */
    zeroCrossPull?: Pull;
    /**
     * Added to the detected zero crossing, -2000..2000 us (positive: the real zero is later). Default 0. Set it only
     * when the module reports the zero crossing at a fixed distance from the real one.
     */
    zeroOffsetUs?: number;
    /**
     * Start boost: every turn-on runs at `startBoostPower` for this long. For bulbs that stay dark when they are
     * switched on at a low brightness. 0..2000 ms, default 0 (off).
     */
    startBoostMs?: number;
    /** Power during the start boost, above 0 and at most 1. Default 0.3. */
    startBoostPower?: number;
}

export interface AdcOptions<P extends number = number> extends BusOptions {
    pin: P;
    /** Default 12 dB (0..~3.1 V). */
    attenuationDb?: 0 | 2.5 | 6 | 12;
}

export interface UartOptions<P extends number = number> extends BusOptions {
    tx: P;
    rx: P;
    /** Default 115200. */
    baud?: number;
    dataBits?: 5 | 6 | 7 | 8;
    parity?: "none" | "even" | "odd";
    stopBits?: 1 | 2;
    /** Frame terminator byte for `onFrame`; default `\n`, `-1` for RX idle. */
    frameDelimiter?: number;
}

export interface RmtTxOptions<P extends number = number> extends BusOptions {
    pin: P;
    /** Default 1 MHz (pulse durations in µs). */
    resolutionHz?: number;
}

export interface RmtLedOptions<P extends number = number> extends BusOptions {
    pin: P;
    ledCount: number;
    chipset?: "ws2812" | "sk6812";
    colorOrder?: "GRB" | "RGB";
}

export interface EndpointOptions {
    /** Slug segment, unique within the scope: lowercase letters, digits, `-` and `_`. */
    id: string;
    /** Display name, at most 32 bytes (Matter NodeLabel). Defaults to `id`. */
    name?: string;
    /** Replaces the builder's default features of the listed clusters. */
    features?: FeatureMap;
}

export interface MatterBuilders {
    /** A pwm or acDimmer output is off or at full brightness (an AC dimmer still ramps between them). */
    onOffLight(options: EndpointOptions & { output?: GpioOutBus | PwmBus | AcDimmerBus }): OnOffLightHandle;
    dimmableLight(options: EndpointOptions & { output?: PwmBus | AcDimmerBus | RmtLedBus }): DimmableLightHandle;
    /** Defaults: XY + ColorTemperature (mandatory for the device type) + HueSaturation. */
    extendedColorLight(
        options: EndpointOptions & { output?: RmtLedBus | PwmBus; hueSaturation?: boolean; enhancedHue?: boolean; colorLoop?: boolean },
    ): ExtendedColorLightHandle;
    temperatureSensor(options: EndpointOptions): TemperatureSensorHandle;
    humiditySensor(options: EndpointOptions): HumiditySensorHandle;
    /** Default sensor: PassiveInfrared. */
    occupancySensor(
        options: EndpointOptions & { sensors?: ClusterFeatures["occupancy_sensing"][] },
    ): OccupancySensorHandle;
    /** Default: position-aware lift. */
    windowCovering(options: EndpointOptions & { tilt?: boolean; positionAware?: boolean }): WindowCoveringHandle;
    fan(
        options: EndpointOptions & { multiSpeed?: boolean; auto?: boolean; rocking?: boolean; wind?: boolean; step?: boolean; airflowDirection?: boolean },
    ): FanHandle;
    /** Default: heating + cooling. */
    thermostat(options: EndpointOptions & { heating?: boolean; cooling?: boolean; auto?: boolean }): ThermostatHandle;
    doorLock(options: EndpointOptions & { pinCredential?: boolean }): DoorLockHandle;
    /** ElectricalSensor with ElectricalPowerMeasurement; default alternating current. */
    electricalPowerSensor(options: EndpointOptions & { current?: "ac" | "dc" }): ElectricalSensorHandle;
    /** Default: momentary switch with release and long press. */
    genericSwitch(
        options: EndpointOptions & { type?: "momentary" | "latching"; longPress?: boolean; multiPress?: boolean },
    ): GenericSwitchHandle;
    /** Low-level escape hatch: any builder device type with an explicit cluster → features list. */
    endpoint(
        options: EndpointOptions & { deviceType: DeviceTypeKey; clusters: FeatureMap; output?: AnyBusHandle },
    ): AnyEndpointHandle;
}

export interface DeviceBuilder<P extends number = number> {
    readonly board: Board;
    /** Slug prefix of this scope (`""` at the root). */
    readonly prefix: string;
    /** Namespaces every endpoint slug and bus label created inside `fn` as `${prefix}/${slug}/…`. */
    scope<R>(slug: string, fn: (dev: DeviceBuilder<P>) => R): R;
    /** Instantiates a module created with `defineModule`. */
    use<R>(mod: DeviceModule<R>): R;

    i2c(options: I2cOptions<P>): I2cBus;
    /**
     * Shares an I2C bus between independent modules: returns the bus on `sda`/`scl` if one exists (lowering its clock
     * to `freqHz` if needed), creates it otherwise. Without pins, returns the device's only I2C bus.
     */
    requireI2c(options?: Partial<I2cOptions<P>>): I2cBus;
    /** Reserves a 7-bit address on an I2C bus; a second claim of the same address throws. */
    claimI2cAddress(bus: I2cBus, address: number, label: string): void;
    gpioIn(options: GpioInOptions<P>): GpioInBus;
    gpioOut(options: GpioOutOptions<P>): GpioOutBus;
    pwm(options: PwmOptions<P>): PwmBus;
    /**
     * A leading-edge (TRIAC) AC dimmer. At most 3 per device, all on the same zero-cross pin. Needs a chip with MCPWM
     * (ESP32-C6, ESP32-H2).
     */
    acDimmer(options: AcDimmerOptions<P>): AcDimmerBus;
    adc(options: AdcOptions<P>): AdcBus;
    uart(options: UartOptions<P>): UartBus;
    rmtTx(options: RmtTxOptions<P>): RmtTxBus;
    rmtLed(options: RmtLedOptions<P>): RmtLedBus;

    readonly matter: MatterBuilders;

    /** Runs `fn` on the device every `intervalMs` (multiple of 100 ms, up to 6,553,500 ms). */
    every<E extends Env>(intervalMs: number, env: E, fn: Lambda<E, undefined>): LambdaRef;
    /** Registers a `.device.ts` driver module to bundle into `logic.lbc`; `config` is passed to its main function. */
    addDeviceModule(specifier: string, config?: { [key: string]: unknown }): DeviceModuleRef;
    /** Adds a build warning (reported by `matterforge build`). */
    warn(message: string): void;
}

/* ------------------------------------------------------------------------------------------------------------------
 * Module resolution and warnings
 * ---------------------------------------------------------------------------------------------------------------- */

export type ModuleResolver = (specifier: string) => string;

let moduleResolver: ModuleResolver | undefined;

/** Sets how `addDeviceModule` fills `resolvedPath` (the Rust host installs `globalThis.__mf_host.resolve` instead). */
export function setModuleResolver(resolver: ModuleResolver | undefined) {
    moduleResolver = resolver;
}

function resolveModule(specifier: string): string {
    const host = (globalThis as { __mf_host?: { resolve?: ModuleResolver } }).__mf_host;
    const resolver = moduleResolver ?? host?.resolve;
    return resolver ? resolver(specifier) : specifier;
}

const buildWarnings = new WeakMap<DeviceBuildIR, readonly string[]>();

/** Non-fatal findings of `defineDevice` (strapping pins, console UART pins, lowered I2C clocks, …). */
export function getBuildWarnings(ir: DeviceBuildIR): readonly string[] {
    return buildWarnings.get(ir) ?? [];
}

/* ------------------------------------------------------------------------------------------------------------------
 * defineModule / defineDevice
 * ---------------------------------------------------------------------------------------------------------------- */

/**
 * Creates a reusable module factory. Instantiate it with `dev.use(factory(options))`; call `dev.scope()` inside so
 * several instances never collide.
 */
export function defineModule<O = void, R = void>(
    setup: (dev: DeviceBuilder, options: O) => R,
    name = setup.name || "module",
): (options: O) => DeviceModule<R> {
    return (options: O) => ({ __mfModule: true, name, setup: (dev: DeviceBuilder) => setup(dev, options) });
}

/** Evaluates `setup` on the host, validates pins, buses and Matter conformance, and returns the canonical IR. */
export function defineDevice<B extends Board>(
    meta: DeviceMeta<B>,
    setup: (dev: DeviceBuilder<GpioOf<B>>) => void,
): DeviceBuildIR {
    const board = checkMeta(meta);
    const build = new Build(board);
    const result = setup(new Builder(build, "") as unknown as DeviceBuilder<GpioOf<B>>) as unknown;
    if (result && typeof (result as { then?: unknown }).then === "function") {
        throw new MatterForgeError("defineDevice: setup must be synchronous (it returned a Promise)");
    }
    if (!build.endpoints.length) {
        throw new MatterForgeError(`defineDevice("${meta.name}"): the device defines no Matter endpoints`);
    }

    const ir: DeviceBuildIR = {
        schemaVersion: IR_SCHEMA_VERSION,
        name: deviceSlug(meta.name),
        displayName: meta.name,
        board: board.id,
        radio: meta.radio ?? board.radios[0],
        bridge: meta.bridge ?? true,
        buses: build.buses,
        endpoints: build.endpoints,
        deviceModules: build.deviceModules,
        lambdas: build.lambdas,
    };

    const issues = validateMatterIR(ir);
    if (issues.length) {
        throw new MatterValidationError(issues);
    }
    buildWarnings.set(ir, build.warnings);
    return ir;
}

function checkMeta(meta: DeviceMeta<Board>): Board {
    if (typeof meta !== "object" || meta === null) {
        throw new MatterForgeError("defineDevice: the first argument must be { name, board, radio? }");
    }
    if (
        typeof meta.name !== "string" ||
        !meta.name.trim() ||
        utf8Length(meta.name) > MAX_NAME_BYTES ||
        /[\u0000-\u001f\u007f]/.test(meta.name)
    ) {
        throw new MatterForgeError(
            `defineDevice: name ${JSON.stringify(meta.name)} must be 1-${MAX_NAME_BYTES} bytes without control characters (Matter ProductName, e.g. "Living Room")`,
        );
    }
    const board = Object.values(boards).find(b => b === meta.board || b.id === (meta.board as Board | undefined)?.id);
    if (!board) {
        throw new MatterForgeError(
            `defineDevice("${meta.name}"): unknown board; use one of ${Object.keys(boards).map(k => `boards.${k}`).join(", ")}`,
        );
    }
    const radio = meta.radio ?? board.radios[0];
    if (!(board.radios as readonly string[]).includes(radio)) {
        throw new MatterForgeError(
            `defineDevice("${meta.name}"): ${board.title} has no ${radio} radio (supported: ${board.radios.join(", ")})`,
        );
    }
    if (board.flashSizeMb < MIN_FLASH_MB) {
        throw new MatterForgeError(`defineDevice("${meta.name}"): ${board.title} has ${board.flashSizeMb} MB flash, ${MIN_FLASH_MB} MB required`);
    }
    if (meta.bridge !== undefined && typeof meta.bridge !== "boolean") {
        throw new MatterForgeError(`defineDevice("${meta.name}"): bridge must be a boolean`);
    }
    return board;
}

/* ------------------------------------------------------------------------------------------------------------------
 * Build state shared by every scope of one defineDevice() run
 * ---------------------------------------------------------------------------------------------------------------- */

interface Claim {
    owner: string;
    site: string;
}

const SEGMENT = /^[a-z0-9][a-z0-9_-]*$/;
const MAX_NAME_BYTES = 32;
const MAX_SLUG_BYTES = 255;

const BUILDER_NAMES: Record<BusKind, string> = {
    gpio_in: "gpioIn",
    gpio_out: "gpioOut",
    i2c: "i2c",
    pwm: "pwm",
    adc: "adc",
    uart: "uart",
    rmt_tx: "rmtTx",
    rmt_led: "rmtLed",
    ac_dimmer: "acDimmer",
};

const DEVICE_SLUG = /^[a-z0-9](?:[a-z0-9-]{0,30}[a-z0-9])?$/;

/**
 * The device slug of a `defineDevice` name: the name itself when it already is one (so existing projects keep their
 * ProductID and output paths), else its ASCII letters and digits joined by "-", at most 32 characters. A name without
 * any ASCII letter or digit (e.g. "Розетка") becomes `device-<FNV-1a of its UTF-16 code units>`.
 */
export function deviceSlug(name: string): string {
    if (DEVICE_SLUG.test(name)) return name;
    const slug = name
        .normalize("NFKD")
        .replace(/[\u0300-\u036f]/g, "")
        .toLowerCase()
        .replace(/[^a-z0-9]+/g, "-")
        .replace(/^-+/, "")
        .slice(0, 32)
        .replace(/-+$/, "");
    if (slug) return slug;
    let hash = 0x811c9dc5;
    for (let i = 0; i < name.length; i++) hash = Math.imul(hash ^ name.charCodeAt(i), 0x01000193);
    return `device-${(hash >>> 0).toString(16).padStart(8, "0")}`;
}

function describeClaim(claim: Claim) {
    return claim.site ? `${claim.owner} (at ${claim.site})` : claim.owner;
}

function utf8Length(text: string) {
    let bytes = 0;
    for (let i = 0; i < text.length; i++) {
        const code = text.charCodeAt(i);
        if (code < 0x80) bytes += 1;
        else if (code < 0x800) bytes += 2;
        else if (code >= 0xd800 && code <= 0xdbff) {
            bytes += 4;
            i++;
        } else bytes += 3;
    }
    return bytes;
}

function checkInteger(value: unknown, min: number, max: number, what: string): number {
    if (typeof value !== "number" || !Number.isInteger(value) || value < min || value > max) {
        throw new MatterForgeError(`${what} must be an integer in ${min}..${max}, got ${JSON.stringify(value)}`);
    }
    return value;
}

function checkFraction(value: unknown, what: string): number {
    if (typeof value !== "number" || !(value >= 0 && value <= 1)) {
        throw new MatterForgeError(`${what} must be a number in 0..1, got ${JSON.stringify(value)}`);
    }
    return value;
}

class Build {
    readonly owner = {};
    readonly board: Board;
    readonly buses: BusIR[] = [];
    readonly endpoints: EndpointIR[] = [];
    readonly deviceModules: DeviceModuleIR[] = [];
    readonly lambdas: LambdaIR[] = [];
    readonly warnings: string[] = [];
    readonly pins = new Map<number, Claim>();
    readonly i2cAddresses = new Map<number, Map<number, Claim>>();
    readonly busHandles = new Map<number, AnyBusHandle>();
    readonly slugs = new Map<string, Claim>();
    timerSlots = 0;

    constructor(board: Board) {
        this.board = board;
    }

    claimPin(pin: unknown, role: string, claim: Claim) {
        const { board } = this;
        const where = `${claim.owner}: ${role}`;
        if (typeof pin !== "number" || !Number.isInteger(pin)) {
            throw new MatterForgeError(`${where} must be a GPIO number, got ${JSON.stringify(pin)}`);
        }
        if (board.reserved[pin]) {
            throw new MatterForgeError(`${where} GPIO${pin} is reserved on ${board.title} (${board.reserved[pin]})`);
        }
        if (!board.gpio.includes(pin)) {
            throw new MatterForgeError(
                `${where} GPIO${pin} does not exist on ${board.title}; valid GPIOs: ${board.gpio.join(", ")}`,
            );
        }
        const previous = this.pins.get(pin);
        if (previous) {
            throw new MatterForgeError(
                `GPIO${pin} conflict: already claimed by ${describeClaim(previous)}, claimed again by ${describeClaim(claim)}`,
            );
        }
        this.pins.set(pin, claim);
        if (board.strapping[pin]) {
            this.warnings.push(
                `${where} GPIO${pin} is a strapping pin (${board.strapping[pin]}); an external pull-up/down can change the boot mode`,
            );
        }
        if (board.shared[pin]) {
            this.warnings.push(`${where} GPIO${pin} is also wired to the ${board.shared[pin]} on ${board.title}`);
        }
    }

    /** A gate that is active during reset switches the mains, so pins that only warn elsewhere are errors here. */
    checkGatePin({ gatePin, zeroCrossPin, inverted }: AcDimmerBusIR, claim: Claim) {
        const { board } = this;
        const strapping = board.strapping[gatePin];
        const shared = board.shared[gatePin];
        let problem: string;
        if (board.reserved[gatePin]) {
            problem = `is reserved on ${board.title} (${board.reserved[gatePin]})`;
        } else if (strapping || shared) {
            problem =
                (strapping ? `is a strapping pin (${strapping})` : `is also wired to the ${shared}`) +
                ` on ${board.title} and can be ${inverted ? "low" : "high"} during reset, which would switch the mains lamp on`;
        } else {
            return;
        }
        const usable = board.gpio.filter(
            pin => !board.strapping[pin] && !board.shared[pin] && !this.pins.has(pin) && pin !== zeroCrossPin,
        );
        const examples = usable.slice(-4).map(pin => `GPIO${pin}`);
        throw new MatterForgeError(
            `${claim.owner}: gatePin GPIO${gatePin} ${problem}; use another pin${examples.length ? `, e.g. ${examples.join(", ")}` : ""}`,
        );
    }

    countBuses(...kinds: BusKind[]) {
        return this.buses.filter(bus => kinds.includes(bus.kind)).length;
    }

    addLambda(
        where: string,
        sourceId: number,
        sourceKind: SourceKind,
        param: number,
        env: unknown,
        fn: unknown,
        conversion?: ValueConversion,
    ): LambdaRef {
        const handlerId = this.lambdas.length + 1;
        checkInteger(handlerId, 1, 0xffff, "lambda count");
        const lambda: LambdaIR = {
            handlerId,
            sourceId,
            sourceKind,
            param,
            env: serializeEnv(env, this.owner, where),
            source: wrapConversion(captureSource(fn, where), conversion),
        };
        this.lambdas.push(lambda);
        return { handlerId };
    }
}

/* ------------------------------------------------------------------------------------------------------------------
 * Scoped builder
 * ---------------------------------------------------------------------------------------------------------------- */

class Builder implements DeviceBuilder {
    readonly #build: Build;
    readonly prefix: string;
    readonly matter: MatterBuilders;

    constructor(build: Build, prefix: string) {
        this.#build = build;
        this.prefix = prefix;
        this.matter = this.#matterBuilders();
    }

    get board() {
        return this.#build.board;
    }

    #path(segment: string) {
        return this.prefix ? `${this.prefix}/${segment}` : segment;
    }

    #checkSegment(segment: unknown, what: string): string {
        if (typeof segment !== "string" || !SEGMENT.test(segment)) {
            throw new MatterForgeError(
                `${what} ${JSON.stringify(segment)} must be lowercase letters, digits, "-" or "_" (e.g. "floor-lamp")`,
            );
        }
        return segment;
    }

    scope<R>(slug: string, fn: (dev: DeviceBuilder) => R): R {
        this.#checkSegment(slug, `dev.scope(): slug`);
        return fn(new Builder(this.#build, this.#path(slug)));
    }

    use<R>(mod: DeviceModule<R>): R {
        if (!mod || mod.__mfModule !== true) {
            throw new MatterForgeError(
                "dev.use() expects a module instance: dev.use(myModule(options)) where myModule = defineModule(...)",
            );
        }
        return mod.setup(this);
    }

    warn(message: string) {
        this.#build.warnings.push(this.prefix ? `${this.prefix}: ${message}` : message);
    }

    /* -------------------------------------------- HAL buses -------------------------------------------- */

    #claim(kind: BusKind, label: string | undefined): Claim & { label: string } {
        const path = this.#path(label ?? kind.replace("_", "-"));
        return { owner: `${BUILDER_NAMES[kind]} "${path}"`, site: callSite(), label: path };
    }

    /** Registers `bus` and returns its handle; `extra` property descriptors (getters included) are copied over. */
    #addBus<T extends AnyBusHandle>(bus: BusIR, claim: { label: string }, extra: object): T {
        const build = this.#build;
        checkInteger(bus.id, 1, 0xff, "bus count");
        build.buses.push(bus);
        const handle = {
            handleType: "bus",
            id: bus.id,
            kind: bus.kind,
            label: claim.label,
            [HANDLE]: {
                type: "bus",
                id: bus.id,
                owner: build.owner,
                describe: `${BUILDER_NAMES[bus.kind]} "${claim.label}"`,
            },
        };
        Object.defineProperties(handle, Object.getOwnPropertyDescriptors(extra));
        build.busHandles.set(bus.id, handle as unknown as AnyBusHandle);
        return handle as unknown as T;
    }

    #limit(kinds: BusKind[], max: number, what: string, claim: Claim) {
        if (this.#build.countBuses(...kinds) >= max) {
            throw new MatterForgeError(`${describeClaim(claim)}: ${this.board.title} has only ${max} ${what}`);
        }
    }

    i2c(options: I2cOptions): I2cBus {
        const claim = this.#claim("i2c", options.label);
        this.#limit(["i2c"], this.board.limits.i2c, "I2C controller(s)", claim);
        const freqHz = checkInteger(options.freqHz ?? 100_000, 1_000, 1_000_000, `${claim.owner}: freqHz`);
        const clockStretchMs = checkInteger(options.clockStretchMs ?? 150, 0, 10_000, `${claim.owner}: clockStretchMs`);
        if (options.sda === options.scl) {
            throw new MatterForgeError(`${describeClaim(claim)}: sda and scl must be different pins`);
        }
        this.#build.claimPin(options.sda, "sda", claim);
        this.#build.claimPin(options.scl, "scl", claim);
        const bus: I2cBusIR = {
            id: this.#build.buses.length + 1,
            kind: "i2c",
            sda: options.sda,
            scl: options.scl,
            freqHz,
            clockStretchMs,
        };
        this.#build.i2cAddresses.set(bus.id, new Map());
        return this.#addBus<I2cBus>(bus, claim, {
            sda: bus.sda,
            scl: bus.scl,
            get freqHz() {
                return bus.freqHz;
            },
        });
    }

    requireI2c(options: Partial<I2cOptions> = {}): I2cBus {
        const build = this.#build;
        const i2cBuses = [...build.busHandles.values()].filter((h): h is I2cBus => h.kind === "i2c");
        if (options.sda === undefined && options.scl === undefined) {
            if (i2cBuses.length === 1) {
                return this.#shareI2c(i2cBuses[0], options.freqHz);
            }
            throw new MatterForgeError(
                i2cBuses.length
                    ? `dev.requireI2c(): ${i2cBuses.length} I2C buses exist (${i2cBuses.map(b => `"${b.label}" sda=${b.sda} scl=${b.scl}`).join(", ")}); pass { sda, scl } to pick one`
                    : `dev.requireI2c(): no I2C bus exists; declare one with dev.i2c({ sda, scl }) or pass { sda, scl }`,
            );
        }
        if (options.sda === undefined || options.scl === undefined) {
            throw new MatterForgeError("dev.requireI2c(): pass both sda and scl, or neither");
        }
        const existing = i2cBuses.find(b => b.sda === options.sda && b.scl === options.scl);
        if (existing) {
            return this.#shareI2c(existing, options.freqHz);
        }
        return this.i2c({ ...options, sda: options.sda, scl: options.scl, label: options.label ?? "i2c" });
    }

    #shareI2c(bus: I2cBus, freqHz: number | undefined): I2cBus {
        if (freqHz !== undefined) {
            checkInteger(freqHz, 1_000, 1_000_000, "dev.requireI2c(): freqHz");
            const ir = this.#build.buses.find(b => b.id === bus.id) as BusIR & { kind: "i2c" };
            if (freqHz < ir.freqHz) {
                this.warn(`I2C bus "${bus.label}" clock lowered from ${ir.freqHz} Hz to ${freqHz} Hz`);
                ir.freqHz = freqHz;
            }
        }
        return bus;
    }

    claimI2cAddress(bus: I2cBus, address: number, label: string) {
        const build = this.#build;
        const info = handleInfo(bus);
        if (!info || info.type !== "bus" || info.owner !== build.owner || bus.kind !== "i2c") {
            throw new MatterForgeError(`${label}: expected an I2C bus handle from dev.i2c() or dev.requireI2c()`);
        }
        const claim: Claim = { owner: `${label} "${this.prefix || "/"}"`, site: callSite() };
        checkInteger(address, 0x08, 0x77, `${describeClaim(claim)}: 7-bit I2C address`);
        const addresses = build.i2cAddresses.get(bus.id)!;
        const previous = addresses.get(address);
        const hex = `0x${address.toString(16).padStart(2, "0")}`;
        if (previous) {
            throw new MatterForgeError(
                `I2C address ${hex} conflict on bus "${bus.label}" (sda=${bus.sda}, scl=${bus.scl}): already used by ${describeClaim(previous)}, claimed again by ${describeClaim(claim)}`,
            );
        }
        addresses.set(address, claim);
    }

    gpioIn(options: GpioInOptions): GpioInBus {
        const claim = this.#claim("gpio_in", options.label);
        this.#build.claimPin(options.pin, "pin", claim);
        const pull = options.pull ?? "up";
        const bus: BusIR = {
            id: this.#build.buses.length + 1,
            kind: "gpio_in",
            pin: options.pin,
            pull,
            debounceMs: checkInteger(options.debounceMs ?? 30, 0, 1000, `${claim.owner}: debounceMs`),
            inverted: options.inverted ?? pull === "up",
        };
        const build = this.#build;
        const where = `${claim.owner}.onClick()`;
        return this.#addBus<GpioInBus>(bus, claim, {
            pin: options.pin,
            onClick: (env: Env, fn: unknown) => build.addLambda(where, bus.id, "gpio_click", 0, env, fn),
        });
    }

    gpioOut(options: GpioOutOptions): GpioOutBus {
        const claim = this.#claim("gpio_out", options.label);
        this.#build.claimPin(options.pin, "pin", claim);
        const bus: BusIR = {
            id: this.#build.buses.length + 1,
            kind: "gpio_out",
            pin: options.pin,
            inverted: options.inverted ?? false,
            openDrain: options.openDrain ?? false,
            initialLevel: options.initialLevel ?? 0,
        };
        return this.#addBus<GpioOutBus>(bus, claim, {
            pin: options.pin });
    }

    pwm(options: PwmOptions): PwmBus {
        const claim = this.#claim("pwm", options.label);
        this.#limit(["pwm"], this.board.limits.ledc, "LEDC PWM channels", claim);
        this.#build.claimPin(options.pin, "pin", claim);
        const bus: BusIR = {
            id: this.#build.buses.length + 1,
            kind: "pwm",
            pin: options.pin,
            freqHz: checkInteger(options.freqHz ?? 1000, 1, 40_000_000, `${claim.owner}: freqHz`),
            resolutionBits: checkInteger(options.resolutionBits ?? 13, 1, 14, `${claim.owner}: resolutionBits`),
            inverted: options.inverted ?? false,
        };
        return this.#addBus<PwmBus>(bus, claim, {
            pin: options.pin });
    }

    acDimmer(options: AcDimmerOptions): AcDimmerBus {
        const claim = this.#claim("ac_dimmer", options.label);
        const where = describeClaim(claim);
        if (!this.board.limits.acDimmer) {
            throw new MatterForgeError(
                `${where}: ${this.board.title} has no MCPWM peripheral, which AC dimmers need; use an ESP32-C6 or ESP32-H2 board`,
            );
        }
        this.#limit(["ac_dimmer"], this.board.limits.acDimmer, "MCPWM outputs for AC dimmers", claim);

        const min = checkFraction(options.min ?? 0.08, `${claim.owner}: min`);
        const max = checkFraction(options.max ?? 0.95, `${claim.owner}: max`);
        if (min >= max) {
            throw new MatterForgeError(`${where}: min (${min}) must be below max (${max})`);
        }
        const startBoostPower = checkFraction(options.startBoostPower ?? 0.3, `${claim.owner}: startBoostPower`);
        if (startBoostPower === 0) {
            throw new MatterForgeError(`${where}: startBoostPower must be above 0; use startBoostMs: 0 for no start boost`);
        }
        const zeroCrossPull = options.zeroCrossPull ?? "none";
        if (!["up", "down", "none"].includes(zeroCrossPull)) {
            throw new MatterForgeError(`${where}: zeroCrossPull must be "up", "down" or "none"`);
        }
        const bus: AcDimmerBusIR = {
            id: this.#build.buses.length + 1,
            kind: "ac_dimmer",
            gatePin: options.gatePin,
            zeroCrossPin: options.zeroCrossPin,
            zeroCrossPull,
            inverted: options.inverted ?? false,
            min,
            max,
            rampMs: checkInteger(options.rampMs ?? 400, 10, 10_000, `${claim.owner}: rampMs`),
            zeroOffsetUs: checkInteger(options.zeroOffsetUs ?? 0, -2000, 2000, `${claim.owner}: zeroOffsetUs`),
            startBoostMs: checkInteger(options.startBoostMs ?? 0, 0, 2000, `${claim.owner}: startBoostMs`),
            startBoostPower,
        };

        if (bus.gatePin === bus.zeroCrossPin) {
            throw new MatterForgeError(`${where}: gatePin and zeroCrossPin must be different pins`);
        }
        this.#build.checkGatePin(bus, claim);
        const first = this.#build.buses.find(b => b.kind === "ac_dimmer");
        if (first) {
            // One mains phase and one MCPWM timer: the zero-cross input belongs to all dimmers, the first one claims it
            for (const key of ["zeroCrossPin", "zeroCrossPull", "zeroOffsetUs"] as const) {
                if (bus[key] !== first[key]) {
                    const owner = this.#build.pins.get(first.zeroCrossPin)!;
                    throw new MatterForgeError(
                        `${where}: ${key} is ${JSON.stringify(bus[key])}, but ${describeClaim(owner)} has ${JSON.stringify(first[key])}; all AC dimmers of a device share one zero-cross input`,
                    );
                }
            }
        } else {
            this.#build.claimPin(bus.zeroCrossPin, "zeroCrossPin", claim);
        }
        this.#build.claimPin(bus.gatePin, "gatePin", claim);
        return this.#addBus<AcDimmerBus>(bus, claim, { gatePin: bus.gatePin, zeroCrossPin: bus.zeroCrossPin });
    }

    adc(options: AdcOptions): AdcBus {
        const claim = this.#claim("adc", options.label);
        if (!(this.board.adc as readonly number[]).includes(options.pin)) {
            throw new MatterForgeError(
                `${describeClaim(claim)}: GPIO${options.pin} has no ADC1 channel on ${this.board.title}; ADC pins: ${this.board.adc.join(", ")}`,
            );
        }
        this.#build.claimPin(options.pin, "pin", claim);
        const attenuationDb = options.attenuationDb ?? 12;
        if (![0, 2.5, 6, 12].includes(attenuationDb)) {
            throw new MatterForgeError(`${describeClaim(claim)}: attenuationDb must be 0, 2.5, 6 or 12`);
        }
        const bus: BusIR = { id: this.#build.buses.length + 1, kind: "adc", pin: options.pin, attenuationDb };
        return this.#addBus<AdcBus>(bus, claim, {
            pin: options.pin });
    }

    uart(options: UartOptions): UartBus {
        const claim = this.#claim("uart", options.label);
        this.#limit(["uart"], this.board.limits.uart, "UART(s) besides the console", claim);
        if (options.tx === options.rx) {
            throw new MatterForgeError(`${describeClaim(claim)}: tx and rx must be different pins`);
        }
        this.#build.claimPin(options.tx, "tx", claim);
        this.#build.claimPin(options.rx, "rx", claim);
        const bus: UartBusIR = {
            id: this.#build.buses.length + 1,
            kind: "uart",
            tx: options.tx,
            rx: options.rx,
            baud: checkInteger(options.baud ?? 115_200, 300, 5_000_000, `${claim.owner}: baud`),
            dataBits: options.dataBits ?? 8,
            parity: options.parity ?? "none",
            stopBits: options.stopBits ?? 1,
            frameDelimiter: checkInteger(options.frameDelimiter ?? 10, -1, 255, `${claim.owner}: frameDelimiter`),
        };
        const build = this.#build;
        const where = `${claim.owner}.onFrame()`;
        return this.#addBus<UartBus>(bus, claim, {
            onFrame: (env: Env, fn: unknown) => build.addLambda(where, bus.id, "uart_frame", 0, env, fn),
        });
    }

    rmtTx(options: RmtTxOptions): RmtTxBus {
        const claim = this.#claim("rmt_tx", options.label);
        this.#limit(["rmt_tx", "rmt_led"], this.board.limits.rmtTx, "RMT TX channels", claim);
        this.#build.claimPin(options.pin, "pin", claim);
        const bus: BusIR = {
            id: this.#build.buses.length + 1,
            kind: "rmt_tx",
            pin: options.pin,
            resolutionHz: checkInteger(options.resolutionHz ?? 1_000_000, 10_000, 80_000_000, `${claim.owner}: resolutionHz`),
        };
        return this.#addBus<RmtTxBus>(bus, claim, {
            pin: options.pin });
    }

    rmtLed(options: RmtLedOptions): RmtLedBus {
        const claim = this.#claim("rmt_led", options.label);
        this.#limit(["rmt_tx", "rmt_led"], this.board.limits.rmtTx, "RMT TX channels", claim);
        this.#build.claimPin(options.pin, "pin", claim);
        const bus: BusIR = {
            id: this.#build.buses.length + 1,
            kind: "rmt_led",
            pin: options.pin,
            ledCount: checkInteger(options.ledCount, 1, 1024, `${claim.owner}: ledCount`),
            chipset: options.chipset ?? "ws2812",
            colorOrder: options.colorOrder ?? "GRB",
        };
        return this.#addBus<RmtLedBus>(bus, claim, {
            pin: options.pin, ledCount: options.ledCount });
    }

    /* -------------------------------------------- Lambdas & modules -------------------------------------------- */

    every<E extends Env>(intervalMs: number, env: E, fn: Lambda<E, undefined>): LambdaRef {
        const build = this.#build;
        const where = `dev.every(${intervalMs})${this.prefix ? ` in "${this.prefix}"` : ""}`;
        checkInteger(intervalMs, 100, 6_553_500, `${where}: intervalMs`);
        if (intervalMs % 100 !== 0) {
            throw new MatterForgeError(`${where}: intervalMs must be a multiple of 100 ms`);
        }
        const slot = ++build.timerSlots;
        return build.addLambda(where, slot, "timer_interval", intervalMs / 100, env, fn);
    }

    addDeviceModule(specifier: string, config: { [key: string]: unknown } = {}): DeviceModuleRef {
        const build = this.#build;
        if (typeof specifier !== "string" || !specifier.trim()) {
            throw new MatterForgeError("dev.addDeviceModule(): specifier must be a module path such as \"@acme/driver/device\"");
        }
        const where = `dev.addDeviceModule("${specifier}")`;
        if (typeof config !== "object" || config === null || Array.isArray(config)) {
            throw new MatterForgeError(`${where}: config must be a plain object`);
        }
        const id = build.deviceModules.length + 1;
        build.deviceModules.push({
            id,
            specifier,
            resolvedPath: resolveModule(specifier),
            config: toJson(config, `${where}: config`, build.owner) as { [key: string]: JsonValue },
        });
        return { id, specifier };
    }

    /* -------------------------------------------- Matter endpoints -------------------------------------------- */

    #endpoint(
        builder: string,
        key: DeviceTypeKey,
        options: EndpointOptions & { output?: AnyBusHandle },
        clusters: FeatureMap,
        outputs: readonly BusKind[] = [],
    ): AnyEndpointHandle {
        const build = this.#build;
        if (typeof options !== "object" || options === null) {
            throw new MatterForgeError(`dev.matter.${builder}(): expected options { id, name? }`);
        }
        const id = this.#checkSegment(options.id, `dev.matter.${builder}(): id`);
        const slug = this.#path(id);
        const site = callSite();
        const where = `dev.matter.${builder}("${slug}")`;
        const previous = build.slugs.get(slug);
        if (previous) {
            throw new MatterForgeError(
                `Endpoint slug "${slug}" is defined twice: ${describeClaim(previous)} and ${describeClaim({ owner: where, site })}; wrap module instances in dev.scope() with distinct slugs`,
            );
        }
        if (utf8Length(slug) > MAX_SLUG_BYTES) {
            throw new MatterForgeError(`${where}: slug is longer than ${MAX_SLUG_BYTES} bytes`);
        }
        const name = options.name ?? id;
        if (typeof name !== "string" || !name.trim() || utf8Length(name) > MAX_NAME_BYTES) {
            throw new MatterForgeError(`${where}: name must be 1-${MAX_NAME_BYTES} bytes (Matter NodeLabel), got ${JSON.stringify(name)}`);
        }
        build.slugs.set(slug, { owner: where, site });

        const features: FeatureMap = { ...clusters };
        for (const [slugKey, list] of Object.entries(options.features ?? {})) {
            if (!(slugKey in clusters)) {
                throw new MatterForgeError(
                    `${where}: features.${slugKey} names a cluster the endpoint does not have (clusters: ${Object.keys(clusters).join(", ")})`,
                );
            }
            (features as Record<string, string[]>)[slugKey] = [...(list as string[])];
        }
        const clusterSlugs = Object.keys(features) as ClusterSlug[];
        const featureIR: EndpointIR["features"] = {};
        for (const slugKey of clusterSlugs) {
            const list = features[slugKey] as string[] | undefined;
            if (list?.length) {
                featureIR[slugKey] = [...list];
            }
        }

        let outputBusId: number | undefined;
        if (options.output !== undefined) {
            const info = handleInfo(options.output);
            if (!info || info.type !== "bus" || info.owner !== build.owner) {
                throw new MatterForgeError(`${where}: output must be a bus handle of this device`);
            }
            const kind = (options.output as AnyBusHandle).kind;
            if (!outputs.includes(kind)) {
                throw new MatterForgeError(
                    `${where}: output cannot be a ${BUILDER_NAMES[kind]} bus (allowed: ${outputs.map(k => BUILDER_NAMES[k]).join(", ") || "none"})`,
                );
            }
            const taken = build.endpoints.find(ep => ep.outputBusId === info.id);
            if (taken) {
                throw new MatterForgeError(`${where}: output ${info.describe} already drives endpoint "${taken.slug}"`);
            }
            outputBusId = info.id;
        }

        const type = DEVICE_TYPES[key];
        const localId = checkInteger(build.endpoints.length + 1, 1, 0xfffe, "endpoint count");
        const endpoint: EndpointIR = {
            localId,
            slug,
            name,
            deviceTypeId: type.id,
            deviceTypeName: type.name,
            clusters: clusterSlugs,
            clusterIds: clusterSlugs.map(s => CLUSTERS[s].id),
            features: featureIR,
        };
        if (outputBusId !== undefined) {
            endpoint.outputBusId = outputBusId;
        }
        build.endpoints.push(endpoint);

        const primaryIsWatched = clusterSlugs[0] === PRIMARY_CLUSTER[key];
        const convert: ValueConversion | undefined = "convert" in type ? type.convert : undefined;
        const handle = {
            handleType: "endpoint",
            localId,
            slug,
            name,
            deviceType: key,
            [HANDLE]: { type: "ep", id: localId, owner: build.owner, describe: `endpoint "${slug}"` },
            onChange: (env: Env, fn: unknown) => {
                if (!primaryIsWatched) {
                    throw new MatterForgeError(`${where}.onChange(): the endpoint's first cluster must be ${PRIMARY_CLUSTER[key]}`);
                }
                return build.addLambda(`${where}.onChange()`, localId, "matter_attr", type.primaryAttr, env, fn, convert);
            },
        };
        if (key === "thermostat") {
            Object.assign(handle, {
                onAttributeChange: (attribute: keyof ThermostatAttributes, env: Env, fn: unknown) => {
                    const attr = THERMOSTAT_ATTRIBUTES[attribute];
                    if (!attr) {
                        throw new MatterForgeError(
                            `${where}.onAttributeChange(): unknown attribute "${String(attribute)}" (${Object.keys(THERMOSTAT_ATTRIBUTES).join(", ")})`,
                        );
                    }
                    return build.addLambda(`${where}.onAttributeChange("${attribute}")`, localId, "matter_attr", attr.id, env, fn, attr.convert);
                },
            });
        }
        return handle as unknown as AnyEndpointHandle;
    }

    #matterBuilders(): MatterBuilders {
        const ep = this.#endpoint.bind(this);
        const LIGHT_ON_OFF: FeatureMap = { on_off: ["Lighting"] };
        const LEVEL: FeatureMap = { level_control: ["OnOff", "Lighting"] };
        const flags = <T extends string>(pairs: [boolean | undefined, T][]) => pairs.filter(([on]) => on).map(([, f]) => f);
        return {
            onOffLight: o => ep("onOffLight", "onOffLight", o, { ...LIGHT_ON_OFF }, ["gpio_out", "pwm", "ac_dimmer"]) as OnOffLightHandle,
            dimmableLight: o =>
                ep(
                    "dimmableLight",
                    "dimmableLight",
                    o,
                    { ...LIGHT_ON_OFF, ...LEVEL },
                    ["pwm", "ac_dimmer", "rmt_led"],
                ) as DimmableLightHandle,
            extendedColorLight: o =>
                ep(
                    "extendedColorLight",
                    "extendedColorLight",
                    o,
                    {
                        ...LIGHT_ON_OFF,
                        ...LEVEL,
                        color_control: [
                            ...flags<ClusterFeatures["color_control"]>([
                                [o.hueSaturation ?? true, "HueSaturation"],
                                [o.enhancedHue, "EnhancedHue"],
                                [o.colorLoop, "ColorLoop"],
                            ]),
                            "Xy",
                            "ColorTemperature",
                        ],
                    },
                    ["rmt_led", "pwm"],
                ) as ExtendedColorLightHandle,
            temperatureSensor: o =>
                ep("temperatureSensor", "temperatureSensor", o, { temperature_measurement: [] }) as TemperatureSensorHandle,
            humiditySensor: o =>
                ep("humiditySensor", "humiditySensor", o, { relative_humidity_measurement: [] }) as HumiditySensorHandle,
            occupancySensor: o =>
                ep("occupancySensor", "occupancySensor", o, {
                    occupancy_sensing: o.sensors ?? ["PassiveInfrared"],
                }) as OccupancySensorHandle,
            windowCovering: o =>
                ep("windowCovering", "windowCovering", o, {
                    window_covering: flags<ClusterFeatures["window_covering"]>([
                        [true, "Lift"],
                        [o.positionAware ?? true, "PositionAwareLift"],
                        [o.tilt, "Tilt"],
                        [o.tilt && (o.positionAware ?? true), "PositionAwareTilt"],
                    ]),
                }) as WindowCoveringHandle,
            fan: o =>
                ep("fan", "fan", o, {
                    fan_control: flags<ClusterFeatures["fan_control"]>([
                        [o.multiSpeed, "MultiSpeed"],
                        [o.auto, "Auto"],
                        [o.rocking, "Rocking"],
                        [o.wind, "Wind"],
                        [o.step, "Step"],
                        [o.airflowDirection, "AirflowDirection"],
                    ]),
                }) as FanHandle,
            thermostat: o =>
                ep("thermostat", "thermostat", o, {
                    thermostat: flags<ClusterFeatures["thermostat"]>([
                        [o.heating ?? true, "Heating"],
                        [o.cooling ?? true, "Cooling"],
                        [o.auto, "AutoMode"],
                    ]),
                }) as ThermostatHandle,
            doorLock: o =>
                ep("doorLock", "doorLock", o, {
                    door_lock: o.pinCredential ? ["PinCredential", "User"] : [],
                }) as DoorLockHandle,
            electricalPowerSensor: o =>
                ep("electricalPowerSensor", "electricalSensor", o, {
                    electrical_power_measurement: [o.current === "dc" ? "DirectCurrent" : "AlternatingCurrent"],
                }) as ElectricalSensorHandle,
            genericSwitch: o => {
                const latching = o.type === "latching";
                return ep("genericSwitch", "genericSwitch", o, {
                    switch_cluster: latching
                        ? ["LatchingSwitch"]
                        : flags<ClusterFeatures["switch_cluster"]>([
                              [true, "MomentarySwitch"],
                              [true, "MomentarySwitchRelease"],
                              [o.longPress ?? true, "MomentarySwitchLongPress"],
                              [o.multiPress, "MomentarySwitchMultiPress"],
                          ]),
                }) as GenericSwitchHandle;
            },
            endpoint: o => {
                if (!o || !(o.deviceType in DEVICE_TYPES)) {
                    throw new MatterForgeError(
                        `dev.matter.endpoint(): deviceType must be one of ${Object.keys(DEVICE_TYPES).join(", ")}`,
                    );
                }
                for (const slug of Object.keys(o.clusters ?? {})) {
                    if (!(slug in CLUSTERS)) {
                        throw new MatterForgeError(
                            `dev.matter.endpoint("${o.id}"): unknown cluster "${slug}"; v1 clusters: ${Object.keys(CLUSTERS).join(", ")}`,
                        );
                    }
                }
                return ep("endpoint", o.deviceType, { ...o, features: undefined }, o.clusters, Object.keys(BUILDER_NAMES) as BusKind[]);
            },
        };
    }
}

const THERMOSTAT_ATTRIBUTES: Record<keyof ThermostatAttributes, { id: number; convert?: ValueConversion }> = {
    systemMode: { id: 0x001c },
    localTemperature: { id: 0x0000, convert: "centi" },
    occupiedCoolingSetpoint: { id: 0x0011, convert: "centi" },
    occupiedHeatingSetpoint: { id: 0x0012, convert: "centi" },
};

/** Deep-copies a device module config to JSON, turning handles into `{ __mf_ep }` / `{ __mf_bus }`. */
function toJson(value: unknown, where: string, owner: object): JsonValue {
    if (value === null || typeof value === "string" || typeof value === "boolean") {
        return value;
    }
    if (typeof value === "number") {
        if (!Number.isFinite(value)) {
            throw new MatterForgeError(`${where} contains ${value}; only finite numbers are allowed`);
        }
        return value;
    }
    const handle = handleInfo(value);
    if (handle) {
        if (handle.owner !== owner) {
            throw new MatterForgeError(`${where} contains ${handle.describe} from a different defineDevice()`);
        }
        return handle.type === "ep" ? { __mf_ep: handle.id } : { __mf_bus: handle.id };
    }
    if (Array.isArray(value)) {
        return value.map((item, i) => toJson(item, `${where}[${i}]`, owner));
    }
    if (typeof value === "object") {
        const out: { [key: string]: JsonValue } = {};
        for (const key of Object.keys(value)) {
            const item = (value as Record<string, unknown>)[key];
            if (item !== undefined) {
                out[key] = toJson(item, `${where}.${key}`, owner);
            }
        }
        return out;
    }
    throw new MatterForgeError(`${where} contains a ${typeof value}; device module config must be JSON`);
}
