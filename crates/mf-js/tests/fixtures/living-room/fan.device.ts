// Device-side module: bundled into logic.lbc and executed by MicroQuickJS on the ESP32.
import { clamp, Hysteresis } from "./util";

interface Runtime {
  log(msg: string): void;
  every(ms: number, fn: () => void): number;
}

export default function fan({ label }: { label: string }, rt: Runtime) {
  const hyst = new Hysteresis(26, 24);
  let polls = 0;
  rt.every(10_000, () => {
    polls += 1;
    const on = hyst.update(clamp(20 + polls, 0, 40));
    rt.log(`${label}: poll #${polls} -> ${on ? "on" : "off"}`);
  });
}
