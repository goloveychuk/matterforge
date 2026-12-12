import { defineDevice } from "@matterforge/sdk";

export default defineDevice({ name: "leaky" }, (dev) => {
  const button = dev.button(9);
  const light = dev.onOffLight("lamp", { name: "Lamp" });
  const threshold: number = 3;
  // Bug: `light` and `threshold` are captured from the host scope instead of the env bag.
  button.onClick({}, (ctx, env) => {
    if (threshold > 1) light.toggle();
  });
});
