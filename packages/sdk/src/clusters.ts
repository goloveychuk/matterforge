/**
 * The 12 starter v1 clusters of the link-time cluster manifest (DESIGN.md §2.1).
 */

export const CLUSTERS = {
    temperature_measurement: { id: 0x0402, matterName: "TemperatureMeasurement", wrapper: "wrap_temp_sensor" },
    relative_humidity_measurement: {
        id: 0x0405,
        matterName: "RelativeHumidityMeasurement",
        wrapper: "wrap_humidity_sensor",
    },
    occupancy_sensing: { id: 0x0406, matterName: "OccupancySensing", wrapper: "wrap_occupancy_sensor" },
    on_off: { id: 0x0006, matterName: "OnOff", wrapper: "wrap_on_off" },
    level_control: { id: 0x0008, matterName: "LevelControl", wrapper: "wrap_level_control" },
    color_control: { id: 0x0300, matterName: "ColorControl", wrapper: "wrap_color_control" },
    window_covering: { id: 0x0102, matterName: "WindowCovering", wrapper: "wrap_window_covering" },
    fan_control: { id: 0x0202, matterName: "FanControl", wrapper: "wrap_fan_control" },
    thermostat: { id: 0x0201, matterName: "Thermostat", wrapper: "wrap_thermostat" },
    door_lock: { id: 0x0101, matterName: "DoorLock", wrapper: "wrap_door_lock" },
    electrical_power_measurement: {
        id: 0x0090,
        matterName: "ElectricalPowerMeasurement",
        wrapper: "wrap_elec_power",
    },
    switch_cluster: { id: 0x003b, matterName: "Switch", wrapper: "wrap_switch" },
} as const;

export type ClusterSlug = keyof typeof CLUSTERS;

export function isClusterSlug(slug: string): slug is ClusterSlug {
    return Object.prototype.hasOwnProperty.call(CLUSTERS, slug);
}

/** Matter 1.6.1 feature names per cluster, as spelled in the IR `features` map. */
export interface ClusterFeatures {
    temperature_measurement: never;
    relative_humidity_measurement: never;
    occupancy_sensing:
        | "Other"
        | "PassiveInfrared"
        | "Ultrasonic"
        | "PhysicalContact"
        | "ActiveInfrared"
        | "Radar"
        | "RfSensing"
        | "Vision"
        | "OccupancyEvent";
    on_off: "Lighting" | "DeadFrontBehavior" | "OffOnly";
    level_control: "OnOff" | "Lighting" | "Frequency";
    color_control: "HueSaturation" | "EnhancedHue" | "ColorLoop" | "Xy" | "ColorTemperature";
    window_covering: "Lift" | "Tilt" | "PositionAwareLift" | "PositionAwareTilt";
    fan_control: "MultiSpeed" | "Auto" | "Rocking" | "Wind" | "Step" | "AirflowDirection";
    thermostat:
        | "Heating"
        | "Cooling"
        | "Occupancy"
        | "Setback"
        | "AutoMode"
        | "LocalTemperatureNotExposed"
        | "MatterScheduleConfiguration"
        | "Presets"
        | "Events"
        | "ThermostatSuggestions";
    door_lock:
        | "PinCredential"
        | "RfidCredential"
        | "FingerCredentials"
        | "WeekDayAccessSchedules"
        | "DoorPositionSensor"
        | "FaceCredentials"
        | "CredentialOverTheAirAccess"
        | "User"
        | "YearDayAccessSchedules"
        | "HolidaySchedules"
        | "Unbolting"
        | "AliroProvisioning"
        | "AliroBleuwb";
    electrical_power_measurement:
        | "DirectCurrent"
        | "AlternatingCurrent"
        | "PolyphasePower"
        | "Harmonics"
        | "PowerQuality";
    switch_cluster:
        | "LatchingSwitch"
        | "MomentarySwitch"
        | "MomentarySwitchRelease"
        | "MomentarySwitchLongPress"
        | "MomentarySwitchMultiPress"
        | "ActionSwitch";
}

export type FeatureMap = { [S in ClusterSlug]?: ClusterFeatures[S][] };
