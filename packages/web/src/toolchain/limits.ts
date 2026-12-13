/**
 * Capacities the SDK's firmware was built with (`vm` / `limits` in sdk-manifest.json, written by
 * scripts/package-sdk.sh). Older manifests lack both keys: nothing is checked for them.
 */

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
}

/** One message per exceeded limit, each naming the SDK and the limit; empty when the build fits. */
export function sdkLimitErrors(manifest: SdkCapacity, usage: { bytecodeBytes?: number; endpointCount: number }): string[] {
    const errors: string[] = [];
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
