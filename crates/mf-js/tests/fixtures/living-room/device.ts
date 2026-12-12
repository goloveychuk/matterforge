import { defineDevice, type DeviceBuilder } from "@matterforge/sdk";
import { bme280 } from "@matterforge/drivers/bme280";
import { PINS, LIMITS, type Pins } from "./pins.ts";

interface LampOptions {
  slug: string;
  name: string;
}

const lamp = (dev: DeviceBuilder, pins: Pins, { slug, name }: LampOptions) => {
  const relay = dev.relay(pins.relay);
  return dev.onOffLight(slug, { name, output: relay });
};

enum Mode {
  Auto = "auto",
  Manual = "manual",
}

export default defineDevice({ name: "living-room", board: "esp32c6-devkit", radio: "wifi" }, (dev) => {
  const i2c = dev.i2c({ sda: PINS.sda, scl: PINS.scl, freqHz: 400_000, clockStretchMs: 150 });
  const button = dev.button(PINS.button, { debounceMs: 25 });
  const light = lamp(dev, PINS, { slug: "floor-lamp/light", name: "Floor Lamp" });
  const { temperature } = dev.use(bme280, { bus: i2c, addr: 0x76, slug: "bme" });
  const fan = dev.deviceModule("./fan.device.ts", { relayPin: PINS.fan, label: "fan" }, { pollIntervalS: 10 });

  // ES2022 inside a device lambda: const/let, arrows, template literals, classes, destructuring, spread.
  button.onClick({ light, limits: { ...LIMITS }, mode: Mode.Auto }, (ctx, env) => {
    class Debouncer {
      #count = 0;
      static readonly MAX = 3;
      hit(): number {
        this.#count += 1;
        return Math.min(this.#count, Debouncer.MAX);
      }
    }
    const { light: lamp, limits: { maxC, ...rest } } = env;
    const merged = { ...rest, mode: env.mode };
    const extra = [...Object.keys(merged), `${env.mode}`];
    let n = new Debouncer().hit();
    const describe = (x: number) => `clicks=${x} max=${maxC} extra=${extra.join("|")}`;
    lamp.toggle();
    ctx.log(describe(n));
  });

  dev.every(60_000, { temperature, light }, (ctx, env) => {
    const t = env.temperature.get(0x0402, 0x0000);
    if (typeof t === "number" && t > 2800) env.light.off();
  });
});
