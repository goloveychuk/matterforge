/**
 * Host-side handles returned by the builders. Inside a lambda, a handle passed through `env` becomes its device proxy
 * (`Hydrate<E>`), so `env.light.toggle()` autocompletes and type-checks.
 */

import type {
    AcDimmerProxy,
    AdcProxy,
    DeviceCtx,
    DimmableLightProxy,
    DoorLockProxy,
    ElectricalSensorProxy,
    ExtendedColorLightProxy,
    FanProxy,
    GenericSwitchProxy,
    GpioInProxy,
    GpioOutProxy,
    HumiditySensorProxy,
    I2cProxy,
    LockState,
    OccupancySensorProxy,
    OnOffLightProxy,
    PwmProxy,
    RmtLedProxy,
    RmtTxProxy,
    SystemMode,
    TemperatureSensorProxy,
    ThermostatProxy,
    UartProxy,
    WindowCoveringProxy,
} from "./device-runtime.ts";
import type { DeviceTypeKey } from "./device-types.ts";
import type { BusKind } from "./ir.ts";

/** Type-only brand carrying the device proxy type of a handle; never present at runtime. */
declare const proxyType: unique symbol;

export interface Branded<P> {
    readonly [proxyType]: P;
}

export interface LambdaRef {
    readonly handlerId: number;
}

export type EnvValue = number | string | boolean | null | AnyHandle;
export type Env = { readonly [key: string]: EnvValue };

/** The `env` a lambda receives: handles replaced by their device proxies. */
export type Hydrate<E> = { readonly [K in keyof E]: E[K] extends Branded<infer P> ? P : E[K] };

export type Lambda<E, V = undefined> = (ctx: DeviceCtx, env: Hydrate<E>, value: V) => void;

/* ---------------------------------------------------------------------------------------------------------------- */

export interface EndpointHandle<P, V> extends Branded<P> {
    readonly handleType: "endpoint";
    readonly localId: number;
    readonly slug: string;
    readonly name: string;
    readonly deviceType: DeviceTypeKey;
    /** Runs `fn` on the device whenever the endpoint's primary attribute changes. */
    onChange<E extends Env>(env: E, fn: Lambda<E, V>): LambdaRef;
}

export type OnOffLightHandle = EndpointHandle<OnOffLightProxy, boolean>;
export type DimmableLightHandle = EndpointHandle<DimmableLightProxy, boolean>;
export type ExtendedColorLightHandle = EndpointHandle<ExtendedColorLightProxy, boolean>;
/** `onChange` value in °C. */
export type TemperatureSensorHandle = EndpointHandle<TemperatureSensorProxy, number | null>;
/** `onChange` value in %RH. */
export type HumiditySensorHandle = EndpointHandle<HumiditySensorProxy, number | null>;
export type OccupancySensorHandle = EndpointHandle<OccupancySensorProxy, boolean>;
/** `onChange` value: current lift position in percent closed. */
export type WindowCoveringHandle = EndpointHandle<WindowCoveringProxy, number | null>;
/** `onChange` value: PercentCurrent. */
export type FanHandle = EndpointHandle<FanProxy, number>;
export type DoorLockHandle = EndpointHandle<DoorLockProxy, LockState>;
/** `onChange` value: active power in W. */
export type ElectricalSensorHandle = EndpointHandle<ElectricalSensorProxy, number | null>;
/** `onChange` value: CurrentPosition. */
export type GenericSwitchHandle = EndpointHandle<GenericSwitchProxy, number>;

export interface ThermostatAttributes {
    systemMode: SystemMode;
    localTemperature: number | null;
    occupiedCoolingSetpoint: number;
    occupiedHeatingSetpoint: number;
}

/** `onChange` value: SystemMode. Temperatures are in °C. */
export interface ThermostatHandle extends EndpointHandle<ThermostatProxy, SystemMode> {
    onAttributeChange<A extends keyof ThermostatAttributes, E extends Env>(
        attribute: A,
        env: E,
        fn: Lambda<E, ThermostatAttributes[A]>,
    ): LambdaRef;
}

export type AnyEndpointHandle = EndpointHandle<unknown, any>;

/* ---------------------------------------------------------------------------------------------------------------- */

export interface BusHandle<K extends BusKind, P> extends Branded<P> {
    readonly handleType: "bus";
    readonly id: number;
    readonly kind: K;
    /** Owner label used in conflict errors, e.g. `floor-lamp/button`. */
    readonly label: string;
}

export interface GpioInBus extends BusHandle<"gpio_in", GpioInProxy> {
    readonly pin: number;
    /** Runs `fn` on the device for every debounced click; `value` is the click count (1 single, 2 double, …). */
    onClick<E extends Env>(env: E, fn: Lambda<E, number>): LambdaRef;
}
export interface GpioOutBus extends BusHandle<"gpio_out", GpioOutProxy> {
    readonly pin: number;
}
export interface I2cBus extends BusHandle<"i2c", I2cProxy> {
    readonly sda: number;
    readonly scl: number;
    readonly freqHz: number;
}
export interface PwmBus extends BusHandle<"pwm", PwmProxy> {
    readonly pin: number;
}
export interface AcDimmerBus extends BusHandle<"ac_dimmer", AcDimmerProxy> {
    readonly gatePin: number;
    readonly zeroCrossPin: number;
}
export interface AdcBus extends BusHandle<"adc", AdcProxy> {
    readonly pin: number;
}
export interface UartBus extends BusHandle<"uart", UartProxy> {
    /** Runs `fn` on the device for every received frame; `value` is the frame text. */
    onFrame<E extends Env>(env: E, fn: Lambda<E, string>): LambdaRef;
}
export interface RmtTxBus extends BusHandle<"rmt_tx", RmtTxProxy> {
    readonly pin: number;
}
export interface RmtLedBus extends BusHandle<"rmt_led", RmtLedProxy> {
    readonly pin: number;
    readonly ledCount: number;
}

export type AnyBusHandle = GpioInBus | GpioOutBus | I2cBus | PwmBus | AcDimmerBus | AdcBus | UartBus | RmtTxBus | RmtLedBus;
export type AnyHandle = AnyEndpointHandle | AnyBusHandle;

export interface DeviceModuleRef {
    /** `DeviceModuleIR.id`; lambdas reach the module's API with `ctx.driver(id)`. */
    readonly id: number;
    readonly specifier: string;
}
