/**
 * Capacities and optional features the SDK's firmware was built with (`vm` / `limits` / `features` in
 * sdk-manifest.json, written by scripts/package-sdk.sh). Older manifests lack these keys: no capacity is checked for
 * them, and they have none of the features.
 */

import type { DeviceBuildIR } from "@matterforge/sdk";
// Plain data module: the SDK entry would pull in the @matter/model bundle
import { linkedOutputs } from "../../../sdk/src/ir.ts";

/** `light_link`: the firmware drives pwm / ac_dimmer outputs from OnOff + CurrentLevel. `ac_dimmer`: that bus kind. */
export type SdkFeature = "light_link" | "ac_dimmer";

export interface SdkVmLimits {
    arena_bytes: number;
    bytecode_max_bytes: number;
    bytecode_storage: "static" | "heap";
}

export interface SdkLimits {
    max_device_endpoints: number;
}

export interface SdkCapacity {
    sdk: string;
    vm?: Partial<SdkVmLimits>;
    limits?: Partial<SdkLimits>;
    features?: readonly string[];
}

/** The SDK features a device cannot run without (as `DeviceBuildIR::required_sdk_features` in crates/mf-js). */
export function requiredSdkFeatures(ir: Pick<DeviceBuildIR, "buses" | "endpoints">): SdkFeature[] {
    const features: SdkFeature[] = [];
    if (linkedOutputs(ir).length) {
        features.push("light_link");
    }
    if (ir.buses.some(bus => bus.kind === "ac_dimmer")) {
        features.push("ac_dimmer");
    }
    return features;
}

/** One message for missing features and one per exceeded limit, each naming the SDK; empty when the build fits. */
export function sdkLimitErrors(
    manifest: SdkCapacity,
    usage: { bytecodeBytes?: number; endpointCount: number; features?: readonly SdkFeature[] },
): string[] {
    const errors: string[] = [];
    const missing = (usage.features ?? []).filter(feature => !manifest.features?.includes(feature));
    if (missing.length) {
        errors.push(
            `the device needs ${missing.join(" and ")}, but the ${manifest.sdk} Core SDK does not list it (features in ` +
                `sdk-manifest.json): this Core SDK is too old for the device and must be updated, or rebuilt with scripts/package-sdk.sh`,
        );
    }
    const maxBytecode = manifest.vm?.bytecode_max_bytes;
    if (usage.bytecodeBytes !== undefined && maxBytecode !== undefined && usage.bytecodeBytes > maxBytecode) {
        errors.push(
            `the compiled device logic is ${usage.bytecodeBytes} B of JS bytecode, but the ${manifest.sdk} SDK holds at most ` +
                `${maxBytecode} B (vm.bytecode_max_bytes): simplify the lambdas or pick an SDK with a larger VM`,
        );
    }
    const maxEndpoints = manifest.limits?.max_device_endpoints;
    if (maxEndpoints !== undefined && usage.endpointCount > maxEndpoints) {
        errors.push(
            `the device has ${usage.endpointCount} endpoints, but the ${manifest.sdk} SDK supports at most ` +
                `${maxEndpoints} device endpoints (limits.max_device_endpoints): remove endpoints or pick an SDK with more`,
        );
    }
    return errors;
}
