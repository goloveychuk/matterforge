/** Messages between the UI and src/worker/build.worker.ts. */

import type { DeviceBuildIR } from "@matterforge/sdk";
import type { TargetId } from "../targets.ts";
import type { SdkFeature } from "../toolchain/limits.ts";

export interface BuildRequest {
    type: "build";
    id: number;
    ir: DeviceBuildIR;
    target: TargetId;
    /** 32-byte Ed25519 seed (signs logic.lbc and the OTA envelopes) and its public key (provisioned into fctry). */
    signingSeed: Uint8Array;
    publicKey: Uint8Array;
    bundleSeq: bigint;
    /** Matter ProductID for fctry.bin / .ota; undefined = mf-wasm `product_id_for_name(ir.name)`. */
    productId?: number;
    vendorId: number;
    /** Per-device Matter commissioning credentials flashed into `fctry.bin`. */
    passcode?: number;
    discriminator?: number;
}

export interface WarmupRequest {
    type: "warmup";
    target: TargetId;
}

export type WorkerRequest = BuildRequest | WarmupRequest;

export type StepId = "runtime" | "bytecode" | "logic" | "fctry" | "manifest" | "sdk" | "link" | "image" | "ota";

export type StepStatus = "pending" | "running" | "done" | "skipped" | "failed";

export interface StepUpdate {
    type: "step";
    id: number;
    step: StepId;
    status: StepStatus;
    detail?: string;
    ms?: number;
    /** 0..1 for long steps (SDK download). */
    progress?: number;
}

export interface LogMessage {
    type: "log";
    id: number;
    level: "info" | "warn" | "error";
    text: string;
}

export interface BuildArtifacts {
    /** Flash images (keyed by file name) with their flash offsets. */
    files: Record<string, { data: Uint8Array; offset?: number }>;
}

export interface BuildReport {
    target: TargetId;
    sdkVersion: string;
    firmwareBytes?: number;
    otaSlotBytes: number;
    headroomBytes?: number;
    logicBytes?: number;
    logicSlotBytes: number;
    bytecodeBytes?: number;
    es5Bytes?: number;
    linkMs?: number;
    elfBytes?: number;
    clustersLinked: string[];
    /** Firmware features logic.lbc cannot run without. */
    requiredFeatures: SdkFeature[];
    wrappersKept?: string[];
    productId?: number;
    flashCode?: number;
    flashData?: number;
    ramData?: number;
    ramBss?: number;
    totalMs: number;
    mfWasm: { available: boolean; source?: string; reason?: string; capabilities: string[] };
}

export interface BuildDone {
    type: "done";
    id: number;
    ok: boolean;
    error?: string;
    report?: BuildReport;
    artifacts?: BuildArtifacts;
}

export interface SdkStatus {
    type: "sdk";
    target: TargetId;
    state: "missing" | "cached" | "downloading" | "ready" | "error";
    bytes?: number;
    detail?: string;
}

export type WorkerMessage = StepUpdate | LogMessage | BuildDone | SdkStatus;
