import climateSensor from "../../sdk/examples/climate-sensor.ts?raw";
import livingRoom from "../../sdk/examples/living-room.ts?raw";
import smartPlug from "../../sdk/examples/smart-plug.ts?raw";
import threadTempSensor from "../../sdk/examples/thread-temp-sensor.ts?raw";

export interface DeviceTemplate {
    id: string;
    title: string;
    description: string;
    source: string;
}

export const TEMPLATES: readonly DeviceTemplate[] = [
    {
        id: "living-room",
        title: "Living Room Hub",
        description: "Climate sensor, wall switch and LED accent lamp with a heat warning",
        source: livingRoom,
    },
    {
        id: "smart-plug",
        title: "Smart Plug",
        description: "Relay outlet with button, ADC current sensing and overload cut-off",
        source: smartPlug,
    },
    {
        id: "climate-sensor",
        title: "Climate Sensor",
        description: "BME280 temperature and humidity, with a warning LED",
        source: climateSensor,
    },
    {
        id: "thread-temp",
        title: "Thread Temperature Sensor",
        description: "SHT4x temperature on a battery, over Thread",
        source: threadTempSensor,
    },
];
