/**
 * Matter device types behind the `dev.matter.*` builders.
 */

import type { ClusterSlug } from "./clusters.ts";
import type { ValueConversion } from "./lambda.ts";

export interface ImplicitCluster {
    /** @matter/model cluster name. */
    name: string;
    /** Feature codes the firmware enables. */
    features?: readonly string[];
}

export interface DeviceTypeInfo {
    id: number;
    /** @matter/model device type name. */
    name: string;
    /**
     * Clusters the firmware adds through the esp_matter device type helper, beside Descriptor (always present). They
     * are not part of the link-time manifest, so the IR leaves them out; the validator adds them back.
     */
    implicit: readonly ImplicitCluster[];
    /** Attribute `onChange` watches in the primary cluster (`clusters[0]`). */
    primaryAttr: number;
    /** How the raw attribute value is converted before it reaches an `onChange` lambda. */
    convert?: ValueConversion;
}

const LIGHT_IMPLICIT: ImplicitCluster[] = [{ name: "Identify" }, { name: "Groups" }, { name: "ScenesManagement" }];
const IDENTIFY: ImplicitCluster[] = [{ name: "Identify" }];

export const DEVICE_TYPES = {
    onOffLight: { id: 0x0100, name: "OnOffLight", implicit: LIGHT_IMPLICIT, primaryAttr: 0x0000 },
    dimmableLight: { id: 0x0101, name: "DimmableLight", implicit: LIGHT_IMPLICIT, primaryAttr: 0x0000 },
    extendedColorLight: { id: 0x010d, name: "ExtendedColorLight", implicit: LIGHT_IMPLICIT, primaryAttr: 0x0000 },
    temperatureSensor: { id: 0x0302, name: "TemperatureSensor", implicit: IDENTIFY, primaryAttr: 0x0000, convert: "centi" },
    humiditySensor: { id: 0x0307, name: "HumiditySensor", implicit: IDENTIFY, primaryAttr: 0x0000, convert: "centi" },
    occupancySensor: { id: 0x0107, name: "OccupancySensor", implicit: IDENTIFY, primaryAttr: 0x0000, convert: "bool" },
    windowCovering: { id: 0x0202, name: "WindowCovering", implicit: IDENTIFY, primaryAttr: 0x000e, convert: "centi" },
    fan: { id: 0x002b, name: "Fan", implicit: [{ name: "Identify" }, { name: "Groups" }], primaryAttr: 0x0003 },
    thermostat: { id: 0x0301, name: "Thermostat", implicit: IDENTIFY, primaryAttr: 0x001c },
    doorLock: { id: 0x000a, name: "DoorLock", implicit: IDENTIFY, primaryAttr: 0x0000 },
    electricalSensor: {
        id: 0x0510,
        name: "ElectricalSensor",
        implicit: [{ name: "PowerTopology", features: ["NODE"] }],
        primaryAttr: 0x0008,
        convert: "milli",
    },
    genericSwitch: { id: 0x000f, name: "GenericSwitch", implicit: IDENTIFY, primaryAttr: 0x0001 },
} as const satisfies Record<string, DeviceTypeInfo>;

export type DeviceTypeKey = keyof typeof DEVICE_TYPES;

export function deviceTypeById(id: number): DeviceTypeInfo | undefined {
    for (const key in DEVICE_TYPES) {
        const info: DeviceTypeInfo = DEVICE_TYPES[key as DeviceTypeKey];
        if (info.id === id) {
            return info;
        }
    }
    return undefined;
}

/** Primary cluster of each builder, which `onChange` routes watch. */
export const PRIMARY_CLUSTER: Record<DeviceTypeKey, ClusterSlug> = {
    onOffLight: "on_off",
    dimmableLight: "on_off",
    extendedColorLight: "on_off",
    temperatureSensor: "temperature_measurement",
    humiditySensor: "relative_humidity_measurement",
    occupancySensor: "occupancy_sensing",
    windowCovering: "window_covering",
    fan: "fan_control",
    thermostat: "thermostat",
    doorLock: "door_lock",
    electricalSensor: "electrical_power_measurement",
    genericSwitch: "switch_cluster",
};
