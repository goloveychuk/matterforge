import { bme280, boards, defineDevice, type DeviceBuilder } from "@matterforge/sdk";
import { PINS, LIMITS, type Pins } from "./pins.ts";

interface LampOptions {
  id: string;
  name: string;
}

const lamp = (dev: DeviceBuilder, pins: Pins, { id, name }: LampOptions) => {
  const relay = dev.gpioOut({ pin: pins.relay });
  return dev.matter.onOffLight({ id, name, output: relay });
};

enum Mode {
  Auto = "auto",
  Manual = "manual",
}

export default defineDevice({ name: "living-room", board: boards.esp32c6_devkit, radio: "wifi" }, (dev) => {
  const i2c = dev.i2c({ sda: PINS.sda, scl: PINS.scl, freqHz: 400_000, clockStretchMs: 150 });
  const button = dev.gpioIn({ pin: PINS.button, debounceMs: 25 });
  const light = lamp(dev, PINS, { id: "floor-lamp", name: "Floor Lamp" });
  const { temperature } = dev.use(bme280({ bus: i2c, id: "bme" }));
  dev.addDeviceModule("./fan.device.ts", { label: "fan" });

  // ES2022 inside a device lambda: const/let, arrows, template literals, classes, destructuring, spread.
  button.onClick({ light, ...LIMITS, mode: Mode.Auto }, (ctx, env) => {
    class Debouncer {
      #count = 0;
      static readonly MAX = 3;
      hit(): number {
        this.#count += 1;
        return Math.min(this.#count, Debouncer.MAX);
      }
    }
    const { light: lamp, maxC, ...rest } = env;
    const merged = { ...rest };
    const extra = [...Object.keys(merged), `${env.mode}`];
    let n = new Debouncer().hit();
    const describe = (x: number) => `clicks=${x} max=${maxC} extra=${extra.join("|")}`;
    lamp.toggle();
    ctx.log(describe(n));
  });

  dev.every(60_000, { temperature, light }, (ctx, env) => {
    const t = env.temperature.get();
    if (t !== null && t > 28) env.light.setOn(false);
  });
});
