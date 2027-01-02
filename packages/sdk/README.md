# @matterforge/sdk

MatterForge devices in TypeScript: the DSL, the drivers and the code around them on the device. `device.ts` runs on the host
(in the browser, in `matterforge`, or in Node), and its `export default defineDevice(...)` is the `DeviceBuildIR` of DESIGN.md
§2.4. Only lambdas and `.device.ts` modules reach the ESP32.

The web IDE and the `matterforge` binary, also the one in Home Assistant, have this package in them and always build with
that copy. [`examples/`](examples) has whole devices, which are the templates of the web IDE too.

```ts
import { bme280, boards, defineDevice } from "@matterforge/sdk";

export default defineDevice({ name: "Living Room", board: boards.esp32c6_devkit, radio: "wifi" }, dev => {
    const climate = dev.use(bme280({ bus: dev.i2c({ sda: 6, scl: 7 }), id: "climate" }));
    const lamp = dev.matter.extendedColorLight({ id: "lamp", output: dev.rmtLed({ pin: 21, ledCount: 60 }) });
    climate.temperature.onChange({ lamp, limitC: 28 }, (ctx, env, celsius) => {
        if (celsius !== null && celsius > env.limitC) env.lamp.setOn(true);
    });
});
```

## API

| | |
| --- | --- |
| `defineDevice(meta, setup)` | Runs `setup(dev)`, checks pins, buses and Matter 1.6.1 conformance, returns the IR. Throws `MatterForgeError` / `MatterValidationError`. `getBuildWarnings(ir)` lists strapping-pin and similar warnings, which `matterforge` prints and the web IDE shows. |
| `defineModule((dev, options) => result)` | Reusable module factory; instantiate with `dev.use(factory(options))`. |
| `dev.scope(slug, fn)` | Prefixes endpoint slugs and bus labels created in `fn` with `slug/`. Modules scope themselves by an `id` option. |
| `dev.i2c / gpioIn / gpioOut / pwm / adc / uart / rmtTx / rmtLed / acDimmer` | HAL buses. `pin` options are typed per board. See [AC dimmer](#ac-dimmer) before you use `acDimmer`. |
| `dev.requireI2c({ sda, scl, freqHz })` | Returns the bus on those pins, creating it if needed (lowest requested clock wins). |
| `dev.claimI2cAddress(bus, addr, label)` | Reserves a 7-bit address; duplicates on one bus throw. |
| `dev.matter.*` | `onOffLight`, `dimmableLight`, `extendedColorLight`, `temperatureSensor`, `humiditySensor`, `occupancySensor`, `windowCovering`, `fan`, `thermostat`, `doorLock`, `electricalPowerSensor`, `genericSwitch`, plus the low-level `endpoint`. |
| `dev.addDeviceModule(specifier, config)` | Bundles a `.device.ts` module into `logic.lbc`; `__mf_init()` calls its default export with `config`. |
| `dev.every(ms, env, fn)`, `handle.onChange(env, fn)`, `gpioIn.onClick(env, fn)`, `uart.onFrame(env, fn)`, `thermostat.onAttributeChange(attr, env, fn)` | Device lambdas. |

## Drivers

Modules for `dev.use(…)`, in [`src/drivers`](src/drivers):

| | |
| --- | --- |
| `bme280({ bus })` | Bosch BME280 on I2C: temperature and humidity |
| `sht4x({ bus })` | Sensirion SHT4x on I2C: temperature and humidity |
| `irAc({ … })` | infrared air conditioner (NEC, Daikin) as a thermostat |
| `smartSwitch({ name, buttonPin, relayPin })` | wall button and relay as a light |

To add one, put `<name>.ts` and the part for the device, `<name>.device.ts`, there, and export it in `src/index.ts`.

## Light outputs

The `output` of a light is the bus that follows it:

| builder | `output` |
| --- | --- |
| `onOffLight` | `gpioOut`, `pwm`, `acDimmer` |
| `dimmableLight` | `pwm`, `acDimmer`, `rmtLed` |
| `extendedColorLight` | `rmtLed`, `pwm` |

The firmware drives `pwm` and `acDimmer` outputs itself: brightness is CurrentLevel / 254 while OnOff is on, else 0. An
`onOffLight` has no level, so its output is off or full. No JS runs for this. `gpioOut` and `rmtLed` outputs are switched
by a generated JS handler that follows OnOff only.

A lambda can still call `env.out.set(0.5)` on a `pwm` or `acDimmer` bus. If the bus is an `output`, the next OnOff or level
change overrides it.

A `pwm` or `acDimmer` output needs a Core SDK with the feature `light_link`, and an AC dimmer needs `ac_dimmer` (`features` in
`sdk-manifest.json`). With an older SDK the build stops and tells you to update it.

Updates always send the firmware along with the logic, so the device then has these features too.

## AC dimmer

`dev.acDimmer` drives a leading-edge (TRIAC) dimmer module with a zero-cross output. Full example: [`examples/dimmer.ts`](examples/dimmer.ts).

```ts
const out = dev.acDimmer({ gatePin: 18, zeroCrossPin: 19, min: 0.08, max: 0.95 });
dev.matter.dimmableLight({ id: "lamp", name: "Living Room", output: out });
```

| option | default | |
| --- | --- | --- |
| `gatePin` | | GPIO that drives the TRIAC gate. Strapping, USB, console UART and on-board LED pins are an error. |
| `zeroCrossPin` | | GPIO of the zero-cross output. |
| `min`, `max` | 0.08, 0.95 | Power at the lowest and at full brightness, as a fraction of the full power of a resistive load. |
| `rampMs` | 400 | Time of a full 0..100 % sweep, 10..10000. |
| `inverted` | `false` | The gate driver is active low. |
| `zeroCrossPull` | `"none"` | `"up"` for an open-collector zero-cross output without its own pull-up. |
| `zeroOffsetUs` | 0 | Moves the detected zero crossing, -2000..2000. Positive: the real zero is later. |
| `startBoostMs`, `startBoostPower` | 0 (off), 0.3 | Every turn-on starts at this power for this long, up to 2000 ms. For bulbs that do not start at `min`. |

A device can have 3 AC dimmers. They must be on the same mains phase and share one zero-cross pin, so `zeroCrossPin`,
`zeroCrossPull` and `zeroOffsetUs` must be equal on all of them. The ESP32-C3 has no MCPWM and cannot do this.

### Wiring and mains safety

**The module carries live mains. A mistake can kill you or start a fire.** If you are not qualified for mains wiring,
have someone who is do it.

- Switch the mains off at the breaker before you touch the module, and check that it is dead.
- Do not connect a computer to the ESP32 over USB while the module is powered. Power the board from an isolated USB
  supply, or disconnect USB. A fault in the module can put mains on the USB ground.
- Put the module in a closed, insulating enclosure with a fuse in the live wire.
- Fit a **10 kOhm resistor from the gate pin to GND**. GPIOs can be pulled up during reset, and without the resistor the
  lamp can flash or stay on until the firmware runs. With `inverted: true`, fit it to 3.3 V instead.
- Connect the module's logic GND and VCC to the ESP32. VCC must be 3.3 V: the GPIOs are not 5 V tolerant.
- The gate cannot be a strapping, USB, console UART or on-board LED pin: these can be high during reset, which would
  switch the lamp on, and the resistor may not hold them low. The build stops and names pins you can use.
- Avoid the same pins for the zero-cross signal. The build warns about them.
- Use incandescent lamps or LED bulbs marked as dimmable with a leading-edge (TRIAC) dimmer. Do not connect motors,
  transformers or bulbs that are not dimmable.

### Choosing `min` and `max`

Level 1 gives `min`, level 254 gives `max`, and the levels between are linear in power. The default `min` of 0.08 turns
the TRIAC on for about the last quarter of each half cycle.

LED bulbs have a minimum of their own. Below it they flicker, drop out or do not start.

1. Set the lamp to its lowest brightness in your controller.
2. If it flickers or is dark, raise `min` in steps of 0.03 until it is steady.
3. Turn it off, wait a minute and turn it on again at the lowest brightness. If it stays dark or starts late, raise
   `min` more, or keep `min` and set a start boost: `startBoostMs: 300`. If that is too short, make it longer before you
   raise `startBoostPower`.
4. Set full brightness. If the lamp flickers there, or the top of the range changes nothing, lower `max`.

Leave `zeroOffsetUs` at 0 unless you measured the module. It is for modules that report the zero crossing early or late by
a fixed time.

### Troubleshooting

The firmware logs the state of the dimmer at warning level, so the lines are in the serial log of every SDK. The summary
line comes once the lock has settled, and again when `missed` or `lock_losses` went up.

| log line | meaning | what to do |
| --- | --- | --- |
| `mains locked: 50.003 Hz, pulse zero-cross signal, pulse 1200 us` | Normal. The dimmer follows the mains and the lamp can turn on. | The frequency must be close to 50 or 60 Hz. If it is not, the input picks up noise. |
| `no zero-cross signal on GPIO 19` | No edges on `zeroCrossPin`. The lamp stays off. | Check that the module has mains and logic power, that GND is connected, and the pin number. For an open-collector output set `zeroCrossPull: "up"`. |
| `zero-cross signal on GPIO 19 is not usable: edges=… rejected=…` | There are edges, but not at a mains rhythm. The lamp stays off. | The pin floats or picks up noise: check GND, the wire and `zeroCrossPull`. |
| `mains lock lost (2 times), outputs off: edges=… rejected=… missed=…` | The signal stopped or became too irregular. The lamp is off until the next lock. | One line after a power cut is normal. If it repeats, shorten the zero-cross wire and keep it away from the mains wires. |
| `mains 50.003 Hz: jitter_ns=… step_ns=… rejected=… missed=… lock_losses=…` | Summary of the tracking, see below. | |

| summary value | meaning | what to do |
| --- | --- | --- |
| `jitter_ns` | Average noise of the detector, before filtering. | A high value alone does not disturb the lamp. Look at `step_ns`. |
| `step_ns` | Average change of the gate timing from one half cycle to the next. This is what a lamp can see. | It should be far below `jitter_ns`. If not, improve the zero-cross signal. |
| `rejected` | Edges at the wrong time, or pulses of the wrong width. | A few are normal. If there are many, look for noise from other loads or a loose wire. |
| `missed` | Zero crossings without a usable edge. | If it keeps rising, the signal is weak: check the pull and the logic supply. |
| `lock_losses` | How often the lock was lost since start. | As for `mains lock lost`. |

| symptom, with a clean log | what to do |
| --- | --- |
| Flickers only at low brightness | The bulb is below its own minimum: raise `min`. |
| Stays dark when switched on at low brightness | Set `startBoostMs`, or raise `min`. |
| Flickers at every brightness | The bulb does not suit a leading-edge dimmer. Try another one, or add a small resistive load. |
| Flashes when the ESP32 resets | The 10 kOhm gate resistor is missing. |
| Glows faintly when off | Leakage through the module. Add a small resistive load in parallel, or try another bulb. |

## Boards

| `boards.*` | Chip | Flash | Radios | Notes |
| --- | --- | --- | --- | --- |
| `esp32c6_devkit` | ESP32-C6 | 8 MB | `wifi`, `thread`, `thread-mtd` | ESP32-C6-DevKitC-1 |
| `esp32c3_devkit` | ESP32-C3 | 4 MB | `wifi` | ESP32-C3-DevKitM-1 (no prebuilt SDK yet) |
| `esp32h2_devkit` | ESP32-H2 | 4 MB | `thread`, `thread-mtd` | ESP32-H2-DevKitM-1: no Wi-Fi, so `radio` defaults to the board's first radio (`thread`) and `radio: "wifi"` is rejected. The firmware has fewer device endpoints and a smaller JS VM than on the C6: `matterforge build` and the web IDE check the SDK's `limits` / `vm` in `sdk-manifest.json`. |

`radio` is `wifi`, `thread` (Full Thread Device: mains powered, routes), or `thread-mtd` (Minimal Thread Device: never routes, for batteries), and defaults to the board's first radio (`wifi` on C6/C3, `thread` on H2); the board's chip and radio select the `<chip>-<radio>[-debug]` SDK.

## Lambdas (M2, no AST walking)

A lambda is captured with `fn.toString()`; everything it uses from the host comes through `env`, a flat object of
numbers, strings, booleans, `null` and endpoint/bus handles (serialized as `{ "__mf_ep": localId }` /
`{ "__mf_bus": busId }`). Inside the lambda, `env` holds typed proxies (`env.light.toggle()`) and `ctx` is a
`DeviceCtx` (`log`, `nowMs`, `after`, `every`, `clearTimer`, `kv`, `state`, `i2c`, `driver`, `matter`).

Route encoding in the IR:

| `sourceKind` | `sourceId` | `param` | lambda value |
| --- | --- | --- | --- |
| `gpio_click` | gpio_in bus | 0 | click count |
| `matter_attr` | endpoint | attribute ID in the endpoint's first cluster | attribute value; °C, %RH, % and W are converted from Matter units by a wrapper in `source` |
| `timer_interval` | timer slot | period / 100 ms | — |
| `uart_frame` | uart bus | 0 | frame text |

`__mf_dispatch(0, timerId)` is reserved for runtime timers (`ctx.after`, driver `rt.every`).
`src/runtime.device.ts` is the device-side runtime (`createRuntime`, `createDispatcher`) that turns IR `env`
into proxies; `src/sim.ts` runs an IR against an in-memory `__mf` for tests. It also models the firmware's link from
OnOff and CurrentLevel to `pwm` and `acDimmer` outputs: `sim.mf.brightness.get(busId)` is the output, 0..1.

## Matter validation

`validateMatterIR(ir)` runs @matter/model's device type conformance (Matter Core §9.2) and cluster variance on every
endpoint. Clusters the esp_matter device type helpers add (Descriptor, Identify, Groups, ScenesManagement,
PowerTopology) are implied by the device type and not listed in the IR. Element-level conformance (attributes,
commands) is the firmware wrappers' responsibility.

`npm run build` bundles the needed part of `@matter/model` 0.18.1 into `dist/matter-model.bundle.js` (ESM, no
`node:` imports), which the Rust crates embed. What QuickJS lacks for it is in `crates/mf-js/src/prelude.js`.

## Device modules

```ts
import type { DeviceModuleMain } from "@matterforge/sdk/device-runtime";

const main: DeviceModuleMain<{ busId: number }, { poll(): void }> = (config, rt) => {
    rt.every(1000, () => __mf.gpioRead(config.busId));
    return { poll() {} }; // reachable from lambdas as ctx.driver(moduleId)
};
export default main;
```

Device code is compiled to ES5 for MicroQuickJS; `tsconfig.device.json` type-checks it against the
ES5 library only.
