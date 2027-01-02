import { defineModule } from "../builder.ts";
import type {
    DeviceModuleRef,
    HumiditySensorHandle,
    I2cBus,
    TemperatureSensorHandle,
} from "../handles.ts";
import type { Sht4xConfig } from "./sht4x.device.ts";

export interface Sht4xOptions {
    bus: I2cBus;
    /** 0x44 (SHT4x-A, default), 0x45 (-B) or 0x46 (-C). */
    address?: 0x44 | 0x45 | 0x46;
    /** Repeatability; default `"high"`. */
    precision?: "high" | "medium" | "low";
    /** Default 30 s. */
    pollIntervalMs?: number;
    /** Scope slug, default `"sht4x"`. */
    id?: string;
    /** Endpoint name prefix, default `"SHT4x"`. */
    name?: string;
}

export interface Sht4x {
    temperature: TemperatureSensorHandle;
    humidity: HumiditySensorHandle;
    driver: DeviceModuleRef;
}

const COMMANDS = { high: 0xfd, medium: 0xf6, low: 0xe0 } as const;

/** SHT4x on I2C: a TemperatureSensor and a HumiditySensor endpoint fed by `sht4x.device.ts`. */
export const sht4x = defineModule((dev, options: Sht4xOptions): Sht4x => {
    const address = options.address ?? 0x44;
    const pollIntervalMs = options.pollIntervalMs ?? 30_000;
    if (!Number.isInteger(pollIntervalMs) || pollIntervalMs < 1000) {
        throw new Error(`sht4x: pollIntervalMs must be an integer >= 1000, got ${pollIntervalMs}`);
    }
    const name = options.name ?? "SHT4x";
    return dev.scope(options.id ?? "sht4x", dev => {
        dev.claimI2cAddress(options.bus, address, "sht4x");
        const temperature = dev.matter.temperatureSensor({ id: "temperature", name: `${name} Temperature` });
        const humidity = dev.matter.humiditySensor({ id: "humidity", name: `${name} Humidity` });
        const config: Sht4xConfig = {
            busId: options.bus.id,
            addr: address,
            tempEpId: temperature.localId,
            humidityEpId: humidity.localId,
            pollIntervalMs,
            command: COMMANDS[options.precision ?? "high"],
        };
        const driver = dev.addDeviceModule("@matterforge/sdk/drivers/sht4x.device", { ...config });
        return { temperature, humidity, driver };
    });
}, "sht4x");

export type { Sht4xApi, Sht4xConfig, Sht4xReading } from "./sht4x.device.ts";
