import { boards, defineDevice } from "@matterforge/sdk";

export default defineDevice({ name: "leaky", board: boards.esp32c6_devkit }, (dev) => {
  const button = dev.gpioIn({ pin: 9 });
  const light = dev.matter.onOffLight({ id: "lamp", name: "Lamp" });
  const threshold: number = 3;
  // Bug: `light` and `threshold` are captured from the host scope instead of the env bag.
  button.onClick({}, (ctx, env) => {
    if (threshold > 1) light.toggle();
  });
});
