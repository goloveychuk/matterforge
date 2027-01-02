import { defineModule } from "../builder.ts";
import type {
    DeviceModuleRef,
    HumiditySensorHandle,
    I2cBus,
    TemperatureSensorHandle,
} from "../handles.ts";
import type { Bme280Config } from "./bme280.device.ts";

export interface Bme280Options {
    /** Bus from `dev.i2c()` / `dev.requireI2c()`. */
    bus: I2cBus;
    /** 0x76 (SDO to GND, default) or 0x77 (SDO to VDDIO). */
    address?: 0x76 | 0x77;
    /** Default 30 s. */
    pollIntervalMs?: number;
    /** Scope slug; endpoints become `${id}/temperature` and `${id}/humidity`. Default `"bme280"`. */
    id?: string;
    /** Endpoint name prefix, default `"BME280"`. */
    name?: string;
}

export interface Bme280 {
    temperature: TemperatureSensorHandle;
    humidity: HumiditySensorHandle;
    /** `ctx.driver<Bme280Api>(driver.id)` reaches the running driver from lambdas. */
    driver: DeviceModuleRef;
}

/** BME280 on I2C: a TemperatureSensor and a HumiditySensor endpoint fed by `bme280.device.ts`. */
export const bme280 = defineModule((dev, options: Bme280Options): Bme280 => {
    const address = options.address ?? 0x76;
    const pollIntervalMs = options.pollIntervalMs ?? 30_000;
    if (!Number.isInteger(pollIntervalMs) || pollIntervalMs < 1000) {
        throw new Error(`bme280: pollIntervalMs must be an integer >= 1000, got ${pollIntervalMs}`);
    }
    const name = options.name ?? "BME280";
    return dev.scope(options.id ?? "bme280", dev => {
        dev.claimI2cAddress(options.bus, address, "bme280");
        const temperature = dev.matter.temperatureSensor({ id: "temperature", name: `${name} Temperature` });
        const humidity = dev.matter.humiditySensor({ id: "humidity", name: `${name} Humidity` });
        const config: Bme280Config = {
            busId: options.bus.id,
            addr: address,
            tempEpId: temperature.localId,
            humidityEpId: humidity.localId,
            pollIntervalMs,
        };
        const driver = dev.addDeviceModule("@matterforge/sdk/drivers/bme280.device", { ...config });
        return { temperature, humidity, driver };
    });
}, "bme280");

export type { Bme280Api, Bme280Config, Bme280Reading } from "./bme280.device.ts";
