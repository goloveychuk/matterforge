/**
 * Typed board pin maps. `defineDevice` narrows every `pin` option to the board's GPIO union and checks it again at
 * build time, so a wrong pin is a type error in the editor and a clear error from `matterforge build`.
 */

import type { BoardId, Radio } from "./ir.ts";

export interface Board<Gpio extends number = number> {
    readonly id: BoardId;
    readonly chip: "esp32c6" | "esp32c3";
    readonly title: string;
    readonly flashSizeMb: number;
    readonly radios: readonly Radio[];
    /** GPIOs a device may claim. */
    readonly gpio: readonly Gpio[];
    /** GPIOs that exist on the chip but are unusable on this board, with the reason. */
    readonly reserved: Readonly<Record<number, string>>;
    /** Strapping pins: claiming one warns, since an external pull can change the boot mode. */
    readonly strapping: Readonly<Record<number, string>>;
    /** Usable pins with an on-board function worth a warning (USB, console UART, on-board LED). */
    readonly shared: Readonly<Record<number, string>>;
    /** ADC1 capable pins. */
    readonly adc: readonly Gpio[];
    /** Peripheral instance limits. */
    readonly limits: { readonly i2c: number; readonly uart: number; readonly rmtTx: number; readonly ledc: number };
}

export type GpioOf<B extends Board> = B extends Board<infer G> ? G : number;

function range<const N extends number[]>(...pins: N): N {
    return pins;
}

/** Espressif ESP32-C6-DevKitC-1 (ESP32-C6-WROOM-1-N8, 8 MB flash). */
const esp32c6_devkit = {
    id: "esp32c6-devkit",
    chip: "esp32c6",
    title: "ESP32-C6-DevKitC-1",
    flashSizeMb: 8,
    radios: ["wifi", "thread"],
    gpio: range(0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23),
    reserved: {
        24: "SPI flash (SPICS0)",
        25: "SPI flash (SPIQ)",
        26: "SPI flash (SPIWP)",
        27: "SPI flash (VDD_SPI)",
        28: "SPI flash (SPIHD)",
        29: "SPI flash (SPICLK)",
        30: "SPI flash (SPID)",
    },
    strapping: { 4: "MTMS", 5: "MTDI", 8: "boot mode (on-board RGB LED)", 9: "BOOT button", 15: "JTAG source" },
    shared: { 8: "on-board WS2812 RGB LED", 12: "USB D-", 13: "USB D+", 16: "UART0 TX (console)", 17: "UART0 RX (console)" },
    adc: range(0, 1, 2, 3, 4, 5, 6),
    limits: { i2c: 2, uart: 1, rmtTx: 2, ledc: 6 },
} as const satisfies Board;

/** Espressif ESP32-C3-DevKitM-1 (ESP32-C3-MINI-1-N4, 4 MB flash). */
const esp32c3_devkit = {
    id: "esp32c3-devkit",
    chip: "esp32c3",
    title: "ESP32-C3-DevKitM-1",
    flashSizeMb: 4,
    radios: ["wifi"],
    gpio: range(0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 18, 19, 20, 21),
    reserved: {
        11: "SPI flash (VDD_SPI)",
        12: "SPI flash (SPIHD)",
        13: "SPI flash (SPIWP)",
        14: "SPI flash (SPICS0)",
        15: "SPI flash (SPICLK)",
        16: "SPI flash (SPID)",
        17: "SPI flash (SPIQ)",
    },
    strapping: { 2: "boot mode", 8: "boot mode (on-board RGB LED)", 9: "BOOT button" },
    shared: { 8: "on-board WS2812 RGB LED", 18: "USB D-", 19: "USB D+", 20: "UART0 RX (console)", 21: "UART0 TX (console)" },
    adc: range(0, 1, 2, 3, 4),
    limits: { i2c: 1, uart: 1, rmtTx: 2, ledc: 6 },
} as const satisfies Board;

export const boards = { esp32c6_devkit, esp32c3_devkit } as const;

export type BoardKey = keyof typeof boards;

/** The 4 MB dual-OTA + logic partition layout (DESIGN.md §3) needs at least this much flash. */
export const MIN_FLASH_MB = 4;
