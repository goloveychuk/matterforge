// Embedded `@matterforge/drivers/bme280` (host side): two Matter endpoints + a bundled device driver.
import { defineModule } from "@matterforge/sdk";

export const bme280 = defineModule((dev, { bus, addr = 0x76, name = "BME280", slug = "bme280", pollIntervalS = 30 } = {}) => {
  if (!bus || bus.kind !== "i2c") throw new Error("bme280: `bus` must be an i2c bus");
  const temperature = dev.temperatureSensor(`${slug}/temperature`, { name: `${name} Temperature` });
  const humidity = dev.humiditySensor(`${slug}/humidity`, { name: `${name} Humidity` });
  const driver = dev.deviceModule("@matterforge/drivers/bme280/device", { bus, addr, temperature, humidity }, { pollIntervalS });
  return { temperature, humidity, driver };
});

export default bme280;
