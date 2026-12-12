// Device-side module: bundled into logic.lbc and executed by MicroQuickJS on the ESP32.
import { clamp, Hysteresis } from "./util";

interface FanConfig {
  relayPin: number;
  label: string;
}

export default function fan({ label }: FanConfig, ctx: { log(msg: string): void }) {
  const hyst = new Hysteresis(26, 24);
  let polls = 0;
  return {
    poll() {
      polls += 1;
      const on = hyst.update(clamp(20 + polls, 0, 40));
      ctx.log(`${label}: poll #${polls} -> ${on ? "on" : "off"}`);
      return on;
    },
    get polls() {
      return polls;
    },
  };
}
