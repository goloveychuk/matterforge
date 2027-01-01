/**
 * WebSerial flasher on espressif/esptool-js 0.7.1:
 *
 * - Full flash (USB): bootloader 0x0, partition table 0x8000, ota_data 0x16000, fctry 0x18000, firmware.bin 0x20000,
 *   logic.lbc 0x3E0000 (stub flasher, deflate, MD5 read-back verification).
 * - Logic only (USB): just the 64 KiB logic_a slot at 0x3E0000 — firmware.bin is untouched, done in < 1 s.
 * - Factory reset: the `nvs` partition (0x9000) is overwritten with 0xFF, dropping Matter fabrics, the Thread
 *   dataset and the endpoint map. A device that still holds a fabric keeps BLE commissioning off, so a re-flash
 *   without it cannot be paired again.
 *
 * The images can depend on the MAC address of the board (`flashImages` with a function).
 *
 * Resets go through `hardResetPort` (esptool-js#279 workaround); USB-Serial/JTAG uses esptool-js's own
 * UsbJtagSerialReset sequence to enter the ROM bootloader.
 */

import { ESPLoader, HardReset, Transport, type IEspLoaderTerminal } from "esptool-js";
import { chipLabel, FLASH, type Mcu } from "../targets.ts";
import { md5Hex } from "../util/md5.ts";
import { hardResetPort } from "./link.ts";

export interface FlashImage {
    name: string;
    address: number;
    data: Uint8Array;
}

export interface FlashProgress {
    image: FlashImage;
    index: number;
    count: number;
    /** bytes of this image written */
    written: number;
    total: number;
    /** 0..1 across all images (by size) */
    overall: number;
}

export interface FlashCallbacks {
    log(line: string): void;
    progress(p: FlashProgress): void;
}

export interface FlashResult {
    chip: string;
    bytes: number;
    ms: number;
}

/** Flash order and offsets of a full flash; images that are absent are skipped (with a warning). */
export const FULL_FLASH_LAYOUT: readonly { name: string; address: number; required: boolean }[] = [
    { name: "bootloader.bin", address: FLASH.bootloader, required: true },
    { name: "partition-table.bin", address: FLASH.partitionTable, required: true },
    { name: "ota_data_initial.bin", address: FLASH.otaData, required: true },
    { name: "fctry.bin", address: FLASH.fctry, required: false },
    { name: "firmware.bin", address: FLASH.ota0, required: true },
    { name: "logic.lbc", address: FLASH.logicA, required: false },
];

/** 0xFF over the whole `nvs` partition: NVS treats erased pages as empty, so the next boot starts uncommissioned. */
export function nvsEraseImage(): FlashImage {
    return { name: "nvs (factory reset)", address: FLASH.nvs, data: new Uint8Array(FLASH.nvsBytes).fill(0xff) };
}

class FixedHardReset extends HardReset {
    readonly #usbSerialJtag: boolean;

    constructor(transport: Transport, usbSerialJtag: boolean) {
        super(transport, usbSerialJtag);
        this.#usbSerialJtag = usbSerialJtag;
    }

    override reset(): Promise<void> {
        return hardResetPort(this.transport.device, this.#usbSerialJtag);
    }
}

function terminal(log: (line: string) => void): IEspLoaderTerminal {
    let partial = "";
    return {
        clean() {
            partial = "";
        },
        write(data: string) {
            partial += data;
        },
        writeLine(data: string) {
            log(partial + data);
            partial = "";
        },
    };
}

export async function flashImages(
    port: SerialPort,
    /** A function gets the MAC address of the board. */
    source: FlashImage[] | ((mac: string) => Promise<FlashImage[]>),
    callbacks: FlashCallbacks,
    options: { baudrate?: number; usbSerialJtag: boolean; chip: Mcu },
): Promise<FlashResult> {
    const t0 = performance.now();
    const transport = new Transport(port, false);
    const loader = new ESPLoader({
        transport,
        baudrate: options.baudrate ?? 921600,
        romBaudrate: 115200,
        terminal: terminal(callbacks.log),
        resetConstructors: { hardReset: (t: Transport) => new FixedHardReset(t, options.usbSerialJtag) },
    });
    try {
        const chip = await loader.main();
        // esptool-js reports e.g. "ESP32-C6 (QFN40) (revision v0.1)"; the digit guard keeps ESP32-C61 from passing for C6
        const expected = chipLabel(options.chip);
        if (!new RegExp(`^${expected}(?![0-9])`, "i").test(chip)) {
            throw new Error(`connected chip is ${chip}; this build targets ${expected}`);
        }
        const images = typeof source === "function" ? await source(await loader.chip.readMac(loader)) : source;
        const total = images.reduce((n, img) => n + img.data.length, 0);
        const before = images.map((_, i) => images.slice(0, i).reduce((n, img) => n + img.data.length, 0));
        await loader.writeFlash({
            fileArray: images.map(img => ({ data: img.data, address: img.address })),
            // keep: the SDK's bootloader.bin already carries the mode / frequency / 4MB header
            flashMode: "keep",
            flashFreq: "keep",
            flashSize: "keep",
            eraseAll: false,
            compress: true,
            reportProgress: (index, written, size) =>
                callbacks.progress({
                    image: images[index],
                    index,
                    count: images.length,
                    written,
                    total: size,
                    overall: total ? (before[index] + written) / total : 1,
                }),
            calculateMD5Hash: md5Hex,
        });
        callbacks.log("Hard resetting via RTS (esptool-js#279 workaround)…");
        await loader.after("hard_reset", options.usbSerialJtag);
        return { chip, bytes: total, ms: performance.now() - t0 };
    } finally {
        await transport.disconnect().catch(() => undefined);
    }
}
