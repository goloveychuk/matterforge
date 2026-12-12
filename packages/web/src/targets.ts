/**
 * Build targets (prebuilt `chip × radio` SDKs from scripts/package-sdk.sh) and the 4 MB dual-OTA flash layout
 * (DESIGN.md §3, firmware/core/partitions_4mb.csv).
 */

import type { DeviceBuildIR } from "@matterforge/sdk";

export type TargetId = "esp32c6-wifi" | "esp32c6-thread" | "esp32c6-thread-mtd";

export interface Target {
    id: TargetId;
    chip: "esp32c6";
    /** `defineDevice({ radio })` value this SDK implements. */
    radio: DeviceBuildIR["radio"];
    label: string;
    detail: string;
}

export const TARGETS: readonly Target[] = [
    { id: "esp32c6-wifi", chip: "esp32c6", radio: "wifi", label: "ESP32-C6 · Wi-Fi", detail: "Matter over Wi-Fi 6 (2.4 GHz)" },
    { id: "esp32c6-thread", chip: "esp32c6", radio: "thread", label: "ESP32-C6 · Thread FTD", detail: "Full Thread Device: mains-powered router" },
    {
        id: "esp32c6-thread-mtd",
        chip: "esp32c6",
        radio: "thread",
        label: "ESP32-C6 · Thread MTD",
        detail: "Minimal Thread Device: battery end device, smallest image",
    },
];

export function targetById(id: string): Target {
    const target = TARGETS.find(t => t.id === id);
    if (!target) {
        throw new Error(`unknown target ${id}`);
    }
    return target;
}

export const FLASH = {
    bootloader: 0x0,
    partitionTable: 0x8000,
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
} as const;
