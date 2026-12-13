# @matterforge/sdk

Host-only TypeScript DSL for MatterForge devices (DESIGN.md Option D1 + M2). `device.ts` runs on the host (rquickjs in
`matterforge build`, or Node) and `export default defineDevice(...)` yields the `DeviceBuildIR` of DESIGN.md §2.4.
Only lambdas and `.device.ts` driver modules reach the ESP32.

```ts
import { boards, defineDevice } from "@matterforge/sdk";
import { bme280 } from "@matterforge/driver-bme280";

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
| `defineDevice(meta, setup)` | Runs `setup(dev)`, checks pins, buses and Matter 1.6.1 conformance, returns the IR. Throws `MatterForgeError` / `MatterValidationError`. `getBuildWarnings(ir)` lists strapping-pin and similar warnings. |
| `defineModule((dev, options) => result)` | Reusable module factory; instantiate with `dev.use(factory(options))`. |
| `dev.scope(slug, fn)` | Prefixes endpoint slugs and bus labels created in `fn` with `slug/`. Modules scope themselves by an `id` option. |
| `dev.i2c / gpioIn / gpioOut / pwm / adc / uart / rmtTx / rmtLed` | HAL buses. `pin` options are typed per board. |
| `dev.requireI2c({ sda, scl, freqHz })` | Returns the bus on those pins, creating it if needed (lowest requested clock wins). |
| `dev.claimI2cAddress(bus, addr, label)` | Reserves a 7-bit address; duplicates on one bus throw. |
| `dev.matter.*` | `onOffLight`, `dimmableLight`, `extendedColorLight`, `temperatureSensor`, `humiditySensor`, `occupancySensor`, `windowCovering`, `fan`, `thermostat`, `doorLock`, `electricalPowerSensor`, `genericSwitch`, plus the low-level `endpoint`. |
| `dev.addDeviceModule(specifier, config)` | Bundles a `.device.ts` module into `logic.lbc`; `__mf_init()` calls its default export with `config`. |
| `dev.every(ms, env, fn)`, `handle.onChange(env, fn)`, `gpioIn.onClick(env, fn)`, `uart.onFrame(env, fn)`, `thermostat.onAttributeChange(attr, env, fn)` | Device lambdas. |

## Boards

| `boards.*` | Chip | Flash | Radios | Notes |
| --- | --- | --- | --- | --- |
| `esp32c6_devkit` | ESP32-C6 | 8 MB | `wifi`, `thread` | ESP32-C6-DevKitC-1 |
| `esp32c3_devkit` | ESP32-C3 | 4 MB | `wifi` | ESP32-C3-DevKitM-1 (no prebuilt SDK yet) |
| `esp32h2_devkit` | ESP32-H2 | 4 MB | `thread` | ESP32-H2-DevKitM-1: no Wi-Fi, so `radio` defaults to the board's first radio (`thread`) and `radio: "wifi"` is rejected. The firmware has fewer device endpoints and a smaller JS VM than on the C6: `matterforge build` and the web IDE check the SDK's `limits` / `vm` in `sdk-manifest.json`. |

`radio` defaults to the board's first radio (`wifi` on the C6 and C3 boards).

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
`src/runtime/runtime.device.ts` is the device-side runtime (`createRuntime`, `createDispatcher`) that turns IR `env`
into proxies; `src/sim.ts` runs an IR against an in-memory `__mf` for tests.

## Matter validation

`validateMatterIR(ir)` runs @matter/model's device type conformance (Matter Core §9.2) and cluster variance on every
endpoint. Clusters the esp_matter device type helpers add (Descriptor, Identify, Groups, ScenesManagement,
PowerTopology) are implied by the device type and not listed in the IR. Element-level conformance (attributes,
commands) is the firmware wrappers' responsibility.

`npm run build` bundles the needed part of `@matter/model` 0.18.1 into `dist/matter-model.bundle.js` (ESM, no
`node:` imports). Load `dist/matter-model.prelude.js` (4 lines: `console`, `performance`, `URL`, `queueMicrotask`
fallbacks) before it in QuickJS. `test/quickjs.test.ts` evaluates the living-room example this way in QuickJS-NG.

## Device modules

```ts
import type { DeviceModuleMain } from "@matterforge/sdk/device-runtime";

const main: DeviceModuleMain<{ busId: number }, { poll(): void }> = (config, rt) => {
    rt.every(1000, () => __mf.gpioRead(config.busId));
    return { poll() {} }; // reachable from lambdas as ctx.driver(moduleId)
};
export default main;
```

Device code is compiled to ES5 for MicroQuickJS; `packages/drivers/tsconfig.device.json` type-checks it against the
ES5 library only.
