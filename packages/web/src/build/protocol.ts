/** Messages between wasm-builder.ts and build.worker.ts. */

import type { DeviceBuildIR } from "@matterforge/sdk";
import type { TargetId } from "../targets.ts";
import type { BuildReport, Step } from "./builder.ts";

export interface BuildRequest {
    type: "build";
    id: number;
    ir: DeviceBuildIR;
    target: TargetId;
    /** The secret half of the signing key. */
    seed: Uint8Array;
    /** Devices only take higher ones. */
    sequence: number;
    /** Default: made from the name of the device. */
    productId?: number;
    passcode: number;
    discriminator: number;
}

export type WorkerRequest = BuildRequest | { type: "warmup"; target: TargetId };

export type WorkerMessage =
    | { type: "step"; id: number; step: Step }
    | { type: "log"; text: string }
    | { type: "done"; id: number; report: BuildReport; totalMs: number; files: { name: string; offset?: number; data: Uint8Array }[] }
    | { type: "failed"; id: number; error: string }
    | { type: "sdk"; target: TargetId; state: "missing" | "cached"; bytes?: number };
