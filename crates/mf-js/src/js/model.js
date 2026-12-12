// Embedded fallback for `@matter/model` (used when packages/sdk/dist/matter-model.bundle.js is not
// available). Covers the 12 MatterForge v1 starter clusters and the device types built from them.

export const clusters = [
  { id: 0x0006, slug: "on_off", name: "OnOff", features: ["Lighting", "DeadFrontBehavior", "OffOnly"] },
  { id: 0x0008, slug: "level_control", name: "LevelControl", features: ["OnOff", "Lighting", "Frequency"] },
  { id: 0x0300, slug: "color_control", name: "ColorControl", features: ["HueSaturation", "EnhancedHue", "ColorLoop", "Xy", "ColorTemperature"] },
  { id: 0x0402, slug: "temperature_measurement", name: "TemperatureMeasurement", features: [] },
  { id: 0x0405, slug: "relative_humidity_measurement", name: "RelativeHumidityMeasurement", features: [] },
  { id: 0x0406, slug: "occupancy_sensing", name: "OccupancySensing", features: ["Other", "PassiveInfrared", "Ultrasonic", "PhysicalContact", "ActiveInfrared", "Radar", "RfSensing", "Vision"] },
  { id: 0x0102, slug: "window_covering", name: "WindowCovering", features: ["Lift", "Tilt", "PositionAwareLift", "AbsolutePosition", "PositionAwareTilt"] },
  { id: 0x0202, slug: "fan_control", name: "FanControl", features: ["MultiSpeed", "Auto", "Rocking", "Wind", "Step", "AirflowDirection"] },
  { id: 0x0201, slug: "thermostat", name: "Thermostat", features: ["Heating", "Cooling", "Occupancy", "AutoMode", "LocalTemperatureNotExposed"] },
  { id: 0x0101, slug: "door_lock", name: "DoorLock", features: ["PinCredential", "RfidCredential", "FingerCredentials", "User", "Notification"] },
  { id: 0x0090, slug: "electrical_power_measurement", name: "ElectricalPowerMeasurement", features: ["DirectCurrent", "AlternatingCurrent", "PolyphasePower", "Harmonics", "PowerQuality"] },
  { id: 0x003b, slug: "switch_cluster", name: "Switch", features: ["LatchingSwitch", "MomentarySwitch", "MomentarySwitchRelease", "MomentarySwitchLongPress", "MomentarySwitchMultiPress"] },
];

export const deviceTypes = [
  { id: 0x0100, name: "OnOffLight", clusters: ["on_off"] },
  { id: 0x0101, name: "DimmableLight", clusters: ["on_off", "level_control"] },
  { id: 0x010c, name: "ColorTemperatureLight", clusters: ["on_off", "level_control", "color_control"] },
  { id: 0x010d, name: "ExtendedColorLight", clusters: ["on_off", "level_control", "color_control"] },
  { id: 0x010a, name: "OnOffPlugInUnit", clusters: ["on_off"] },
  { id: 0x010b, name: "DimmablePlugInUnit", clusters: ["on_off", "level_control"] },
  { id: 0x0302, name: "TemperatureSensor", clusters: ["temperature_measurement"] },
  { id: 0x0307, name: "HumiditySensor", clusters: ["relative_humidity_measurement"] },
  { id: 0x0107, name: "OccupancySensor", clusters: ["occupancy_sensing"] },
  { id: 0x0202, name: "WindowCovering", clusters: ["window_covering"] },
  { id: 0x002b, name: "Fan", clusters: ["fan_control"] },
  { id: 0x0301, name: "Thermostat", clusters: ["thermostat"] },
  { id: 0x000a, name: "DoorLock", clusters: ["door_lock"] },
  { id: 0x000f, name: "GenericSwitch", clusters: ["switch_cluster"] },
  { id: 0x0510, name: "ElectricalSensor", clusters: ["electrical_power_measurement"] },
];

export const clusterBySlug = (slug) => clusters.find((c) => c.slug === slug || c.name === slug);
export const clusterById = (id) => clusters.find((c) => c.id === id);
export const deviceTypeByName = (name) => deviceTypes.find((d) => d.name === name);
export const deviceTypeById = (id) => deviceTypes.find((d) => d.id === id);

export const Matter = {
  revision: "1.6.1 (MatterForge embedded subset)",
  clusters,
  deviceTypes,
  get(kind, nameOrId) {
    const list = kind === "cluster" ? clusters : deviceTypes;
    return list.find((x) => x.id === nameOrId || x.name === nameOrId || x.slug === nameOrId);
  },
};

export default Matter;
