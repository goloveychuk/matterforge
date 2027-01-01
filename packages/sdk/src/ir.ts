/**
 * Host Builder JSON IR (DESIGN.md §2.4): what `defineDevice()` returns from `export default` and `crates/mf-js` consumes.
 */

import type { ClusterSlug } from "./clusters.ts";

export const IR_SCHEMA_VERSION = 1;

export type BoardId = "esp32c6-devkit" | "esp32c3-devkit" | "esp32h2-devkit";
/** `thread`: mains-powered Full Thread Device that routes; `thread-mtd`: battery-friendly Minimal Thread Device that never routes. */
export type Radio = "wifi" | "thread" | "thread-mtd";

/** Bus kinds and their Section 1 `kind` byte (DESIGN.md §2.2, `mf_bus_kind_t`). */
export const BUS_KIND_CODES = {
    gpio_in: 1,
    gpio_out: 2,
    i2c: 3,
    pwm: 4,
    adc: 5,
    uart: 6,
    rmt_tx: 7,
    rmt_led: 8,
    ac_dimmer: 9,
} as const;
export type BusKind = keyof typeof BUS_KIND_CODES;

/** Route source kinds and their Section 2 `source_kind` byte (`mf_route_source_kind_t`). */
export const SOURCE_KIND_CODES = {
    gpio_click: 1,
    matter_attr: 2,
    timer_interval: 3,
    uart_frame: 4,
    driver_poll: 5,
} as const;
export type SourceKind = keyof typeof SOURCE_KIND_CODES;

export type Pull = "up" | "down" | "none";

export interface GpioInBusIR {
    id: number;
    kind: "gpio_in";
    pin: number;
    pull: Pull;
    debounceMs: number;
    inverted: boolean;
}

export interface GpioOutBusIR {
    id: number;
    kind: "gpio_out";
    pin: number;
    inverted: boolean;
    openDrain: boolean;
    initialLevel: 0 | 1;
}

export interface I2cBusIR {
    id: number;
    kind: "i2c";
    sda: number;
    scl: number;
    freqHz: number;
    clockStretchMs: number;
}

export interface PwmBusIR {
    id: number;
    kind: "pwm";
    pin: number;
    freqHz: number;
    resolutionBits: number;
    inverted: boolean;
}

export interface AdcBusIR {
    id: number;
    kind: "adc";
    pin: number;
    attenuationDb: 0 | 2.5 | 6 | 12;
}

export interface UartBusIR {
    id: number;
    kind: "uart";
    tx: number;
    rx: number;
    baud: number;
    dataBits: 5 | 6 | 7 | 8;
    parity: "none" | "even" | "odd";
    stopBits: 1 | 2;
    /** Byte that terminates a `uart_frame` event (e.g. 10 for '\n'); -1 delivers frames on RX idle. */
    frameDelimiter: number;
}

export interface RmtTxBusIR {
    id: number;
    kind: "rmt_tx";
    pin: number;
    /** RMT tick rate; pulse durations passed to `__mf.rmtTxPulses` are in ticks (1 MHz = microseconds). */
    resolutionHz: number;
}

export interface RmtLedBusIR {
    id: number;
    kind: "rmt_led";
    pin: number;
    ledCount: number;
    chipset: "ws2812" | "sk6812";
    colorOrder: "GRB" | "RGB";
}

/** Leading-edge (TRIAC) AC dimmer. `min`, `max` and `startBoostPower` are power fractions of a resistive load, 0..1. */
export interface AcDimmerBusIR {
    id: number;
    kind: "ac_dimmer";
    gatePin: number;
    /** The same pin on every ac_dimmer bus of a device. */
    zeroCrossPin: number;
    zeroCrossPull: Pull;
    inverted: boolean;
    min: number;
    max: number;
    rampMs: number;
    zeroOffsetUs: number;
    startBoostMs: number;
    startBoostPower: number;
}

export type BusIR =
    | GpioInBusIR
    | GpioOutBusIR
    | I2cBusIR
    | PwmBusIR
    | AdcBusIR
    | UartBusIR
    | RmtTxBusIR
    | RmtLedBusIR
    | AcDimmerBusIR;

export interface EndpointIR {
    /** 1-based builder handle ID (`local_id` in Section 1). */
    localId: number;
    /** Stable slug, mapped through NVS to a monotonic Matter EndpointId. */
    slug: string;
    name: string;
    deviceTypeId: number;
    deviceTypeName: string;
    /** Link-time manifest cluster slugs (DESIGN.md §2.1); Descriptor/Identify/Groups/Scenes are implied by the device type. */
    clusters: ClusterSlug[];
    clusterIds: number[];
    /** Enabled features per cluster, by Matter feature name (e.g. `"Lighting"`). */
    features: Partial<Record<ClusterSlug, string[]>>;
    /**
     * Bus that follows the endpoint: pwm and ac_dimmer outputs are driven by the firmware (see `linkedOutputs`),
     * gpio_out and rmt_led outputs by a JS handler `crates/mf-js` generates.
     */
    outputBusId?: number;
}

export type JsonValue = number | string | boolean | null | JsonValue[] | { [key: string]: JsonValue };

export interface DeviceModuleIR {
    id: number;
    specifier: string;
    resolvedPath: string;
    config: { [key: string]: JsonValue };
}

export type EnvRefIR = { __mf_ep: number } | { __mf_bus: number };
export type EnvValueIR = number | string | boolean | null | EnvRefIR;

export interface LambdaIR {
    /** Passed to `__mf_dispatch(handlerId, arg)`; 0 is reserved for runtime timers. */
    handlerId: number;
    /**
     * - `gpio_click`: gpio_in bus id
     * - `matter_attr`: endpoint localId (watches `param` in the endpoint's primary cluster, `clusters[0]`)
     * - `timer_interval`: 1-based interval timer slot
     * - `uart_frame`: uart bus id
     */
    sourceId: number;
    sourceKind: SourceKind;
    /** `matter_attr`: attribute ID; `timer_interval`: period in units of 100 ms; otherwise 0. */
    param: number;
    env: { [key: string]: EnvValueIR };
    /** Standalone function expression `(ctx, env, arg) => void`, compiled by `crates/mf-js` to ES5. */
    source: string;
}

export interface DeviceBuildIR {
    schemaVersion: typeof IR_SCHEMA_VERSION;
    /** Device slug derived from `displayName`: output paths, ProductID, OTA version strings. */
    name: string;
    /** The `defineDevice` name, written to fctry `mf/product_name` (Matter BasicInformation ProductName). */
    displayName: string;
    board: BoardId;
    radio: Radio;
    /** `logic.lbc` flags bit 0 (bridge_enabled). */
    bridge: boolean;
    buses: BusIR[];
    endpoints: EndpointIR[];
    deviceModules: DeviceModuleIR[];
    lambdas: LambdaIR[];
}

/**
 * The outputs the firmware drives itself from OnOff and CurrentLevel (DESIGN.md §2.2, "Linked light outputs"): pwm and
 * ac_dimmer buses named by the `outputBusId` of an endpoint that has OnOff.
 */
export function linkedOutputs(
    ir: Pick<DeviceBuildIR, "buses" | "endpoints">,
): { endpoint: EndpointIR; bus: PwmBusIR | AcDimmerBusIR }[] {
    return ir.endpoints.flatMap(endpoint => {
        const bus = ir.buses.find(b => b.id === endpoint.outputBusId);
        return bus && (bus.kind === "pwm" || bus.kind === "ac_dimmer") && endpoint.clusterIds.includes(0x0006)
            ? [{ endpoint, bus }]
            : [];
    });
}
