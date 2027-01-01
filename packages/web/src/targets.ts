/**
 * Build targets (prebuilt `<mcu>-<radio>[-debug]` SDKs from scripts/package-sdk.sh) and the 4 MB dual-OTA flash layout
 * (DESIGN.md §3, firmware/core/partitions_4mb.csv).
 */

import type { DeviceBuildIR } from "@matterforge/sdk";
import type { Radio } from "../../sdk/src/ir.ts";

/** MCUs with a Core config: the per-chip overrides live in firmware/core/sdkconfig.defaults.core.<mcu>. */
export type Mcu = "esp32c6" | "esp32h2";
/** `<mcu>-<radio>[-debug]`: the SDK names of scripts/sdk-matrix.sh (`-debug` appends sdkconfig.defaults.debug). */
export type TargetId = `${Mcu}-${Radio}` | `${Mcu}-${Radio}-debug`;

export interface Target {
    id: TargetId;
    chip: Mcu;
    /** `defineDevice({ radio })` value this SDK implements. */
    radio: Radio;
    /** Verbose-logging variant (CHIP progress, ESP-IDF info, OpenThread note). */
    debug: boolean;
    label: string;
    detail: string;
}

/** The valid MCU × radio × debug combinations, in scripts/sdk-matrix.sh order (CI checks they match). */
const TARGET_IDS: readonly TargetId[] = [
    "esp32c6-wifi",
    "esp32c6-thread",
    "esp32c6-thread-mtd",
    "esp32c6-wifi-debug",
    "esp32c6-thread-debug",
    "esp32c6-thread-mtd-debug",
    "esp32h2-thread",
    "esp32h2-thread-mtd",
    "esp32h2-thread-debug",
    "esp32h2-thread-mtd-debug",
];

export const RADIOS: Record<Radio, { label: string; detail: string }> = {
    wifi: { label: "Wi-Fi", detail: "Matter over Wi-Fi 6 (2.4 GHz)" },
    thread: { label: "Thread", detail: "Full Thread Device: mains-powered, extends the mesh" },
    "thread-mtd": { label: "Thread (battery)", detail: "Minimal Thread Device: never routes, smallest image" },
};

/** `esp32h2` → "ESP32-H2". */
export function chipLabel(chip: string): string {
    return chip.toUpperCase().replace(/^ESP32(?=[A-Z])/, "ESP32-");
}

function describeTarget(id: TargetId): Target {
    const debug = id.endsWith("-debug");
    const base = debug ? id.slice(0, -"-debug".length) : id;
    const chip = base.slice(0, base.indexOf("-")) as Mcu;
    const radio = base.slice(chip.length + 1) as Radio;
    const logs = `CHIP progress / ESP-IDF info${radio === "wifi" ? "" : " / OpenThread note"}`;
    return {
        id,
        chip,
        radio,
        debug,
        label: `${chipLabel(chip)} · ${RADIOS[radio].label}${debug ? " (debug logs)" : ""}`,
        detail: debug
            ? `${RADIOS[radio].label} SDK with verbose ${logs} logs for bring-up (~50 KB larger image)`
            : RADIOS[radio].detail,
    };
}

export const TARGETS: readonly Target[] = TARGET_IDS.map(describeTarget);

export function targetById(id: string): Target {
    const target = TARGETS.find(t => t.id === id);
    if (!target) {
        throw new Error(`unknown target ${id}`);
    }
    return target;
}

/** The SDK for the board and radio in device.ts. `undefined`: there is none, like for the ESP32-C3. */
export function targetFor(device: Pick<DeviceBuildIR, "board" | "radio">, debug = false): Target | undefined {
    return TARGETS.find(t => t.chip === device.board.split("-")[0] && t.radio === device.radio && t.debug === debug);
}

export const FLASH = {
    bootloader: 0x0,
    partitionTable: 0x8000,
    /** Matter fabrics, Thread dataset, endpoint map: erased by a factory reset. */
    nvs: 0x9000,
    otaData: 0x16000,
    fctry: 0x18000,
    ota0: 0x20000,
    logicA: 0x3e0000,
    logicB: 0x3f0000,
    /** `ota_0` / `ota_1` size: 1,920 KiB. */
    otaSlotBytes: 0x1e0000,
    /** `logic_a` / `logic_b` size: 64 KiB. */
    logicSlotBytes: 0x10000,
    /** `fctry` NVS size: 24 KiB. */
    fctryBytes: 0x6000,
    /** `nvs` size: 52 KiB. */
    nvsBytes: 0xd000,
} as const;
