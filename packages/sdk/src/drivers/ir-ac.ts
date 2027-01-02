import { defineModule } from "../builder.ts";
import type {
    DeviceModuleRef,
    RmtTxBus,
    TemperatureSensorHandle,
    ThermostatHandle,
} from "../handles.ts";
import type { IrAcApi, IrAcConfig, NecCodes } from "./ir-ac.device.ts";

export interface IrAcOptions {
    /** IR LED driver pin (an RMT TX channel is created); or pass an existing `bus`. */
    pin?: number;
    bus?: RmtTxBus;
    /** The codes of the remote, which has to use the NEC protocol. */
    nec: NecCodes;
    /** Supported setpoint range; default 16..30 °C. */
    minC?: number;
    maxC?: number;
    /** Offer heating (default true). */
    heating?: boolean;
    /** Feeds the Thermostat's LocalTemperature from a sensor endpoint. */
    roomTemperature?: TemperatureSensorHandle;
    /** Scope slug, default `"ac"`. */
    id?: string;
    /** Endpoint name, default `"Air Conditioner"`. */
    name?: string;
}

export interface IrAc {
    thermostat: ThermostatHandle;
    bus: RmtTxBus;
    driver: DeviceModuleRef;
}

/** IR-controlled air conditioner exposed as a Matter Thermostat, driven by `ir-ac.device.ts`. */
export const irAc = defineModule((dev, options: IrAcOptions): IrAc => {
    if (!options.nec) {
        throw new Error("irAc: pass the codes of the remote as `nec`");
    }
    const minC = options.minC ?? 16;
    const maxC = options.maxC ?? 30;
    if (!(minC < maxC)) {
        throw new Error(`irAc: minC (${minC}) must be below maxC (${maxC})`);
    }
    return dev.scope(options.id ?? "ac", dev => {
        let bus = options.bus;
        if (!bus) {
            if (options.pin === undefined) {
                throw new Error("irAc: pass the IR LED `pin` or an rmtTx `bus`");
            }
            bus = dev.rmtTx({ pin: options.pin, label: "ir" });
        }
        const thermostat = dev.matter.thermostat({
            id: "thermostat",
            name: options.name ?? "Air Conditioner",
            heating: options.heating ?? true,
            cooling: true,
        });
        const config: IrAcConfig = {
            busId: bus.id,
            epId: thermostat.localId,
            nec: options.nec,
            minC,
            maxC,
        };
        const driver = dev.addDeviceModule("@matterforge/sdk/drivers/ir-ac.device", { ...config });

        for (const attribute of ["systemMode", "occupiedCoolingSetpoint", "occupiedHeatingSetpoint"] as const) {
            thermostat.onAttributeChange(attribute, { driver: driver.id }, (ctx, env) => {
                ctx.driver<IrAcApi>(env.driver).sync();
            });
        }
        if (options.roomTemperature) {
            options.roomTemperature.onChange({ ac: thermostat }, (_ctx, env, celsius) => {
                env.ac.setLocalTemperature(celsius);
            });
        }
        return { thermostat, bus, driver };
    });
}, "irAc");

export type { IrAcApi, IrAcConfig, NecCodes } from "./ir-ac.device.ts";
