/**
 * Sources of the `.device.ts` runtime modules a device can bundle into `logic.lbc` (`dev.addDeviceModule(...)`),
 * keyed by import specifier. The build worker hands them to mf-wasm's ES5 codegen; `resolvedPath` in the IR points at
 * the virtual path below (what `matterforge build` reports as the module's file).
 */

import sdkRuntime from "../../../sdk/src/runtime/runtime.device.ts?raw";
import bme280Device from "../../../drivers/bme280/bme280.device.ts?raw";
import irAcDevice from "../../../drivers/ir-ac/ir-ac.device.ts?raw";
import sht4xDevice from "../../../drivers/sht4x/sht4x.device.ts?raw";

export interface DeviceModuleSource {
    /** Virtual resolved path (node_modules layout). */
    path: string;
    source: string;
}

/** `crates/mf-js` RUNTIME_SPECIFIER: always bundled first. */
export const RUNTIME_SPECIFIER = "@matterforge/sdk/runtime";

export const DEVICE_MODULES: Readonly<Record<string, DeviceModuleSource>> = {
    [RUNTIME_SPECIFIER]: { path: "/node_modules/@matterforge/sdk/src/runtime/runtime.device.ts", source: sdkRuntime },
    "@matterforge/driver-bme280/device": { path: "/node_modules/@matterforge/driver-bme280/bme280.device.ts", source: bme280Device },
    "@matterforge/driver-sht4x/device": { path: "/node_modules/@matterforge/driver-sht4x/sht4x.device.ts", source: sht4xDevice },
    "@matterforge/driver-ir-ac/device": { path: "/node_modules/@matterforge/driver-ir-ac/ir-ac.device.ts", source: irAcDevice },
};

export function resolveDeviceModule(specifier: string): string {
    const mod = DEVICE_MODULES[specifier];
    if (!mod) {
        throw new Error(
            `device module "${specifier}" is not available in the browser IDE (available: ${Object.keys(DEVICE_MODULES).join(", ")})`,
        );
    }
    return mod.path;
}
