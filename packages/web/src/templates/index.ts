import livingRoom from "../../../../examples/living-room/device.ts?raw";
import type { TargetId } from "../targets.ts";
import climateSensor from "./climate-sensor.ts?raw";
import smartPlug from "./smart-plug.ts?raw";
import threadTempSensor from "./thread-temp-sensor.ts?raw";

export interface DeviceTemplate {
    id: string;
    title: string;
    description: string;
    target: TargetId;
    source: string;
}

export const TEMPLATES: readonly DeviceTemplate[] = [
    {
        id: "living-room",
        title: "Living Room Hub",
        description: "BME280 + wall switch relay + WS2812 accent lamp with a heat-warning automation (examples/living-room)",
        target: "esp32c6-wifi",
        source: livingRoom,
    },
    {
        id: "smart-plug",
        title: "Smart Plug (OnOff + Power)",
        description: "Relay outlet with button, ADC current sensing and overload cut-off",
        target: "esp32c6-wifi",
        source: smartPlug,
    },
    {
        id: "climate-sensor",
        title: "Climate Sensor (BME280)",
        description: "Temperature + humidity over I2C with a humidity warning LED",
        target: "esp32c6-wifi",
        source: climateSensor,
    },
    {
        id: "thread-temp",
        title: "Thread Temperature Sensor",
        description: "SHT4x on a battery Minimal Thread Device (esp32c6-thread-mtd)",
        target: "esp32c6-thread-mtd",
        source: threadTempSensor,
    },
];
