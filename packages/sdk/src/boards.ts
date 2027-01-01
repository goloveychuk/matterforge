/**
 * Typed board pin maps. `defineDevice` narrows every `pin` option to the board's GPIO union and checks it again at
 * build time, so a wrong pin is a type error in the editor and a clear error from `matterforge build`.
 *
 * crates/mf-js/src/boards.rs repeats the pins of the boards that can drive AC dimmers; a test there compares the two.
 */

import type { BoardId, Radio } from "./ir.ts";

export interface Board<Gpio extends number = number> {
    readonly id: BoardId;
    readonly chip: "esp32c6" | "esp32c3" | "esp32h2";
    readonly title: string;
    readonly flashSizeMb: number;
    readonly radios: readonly Radio[];
    /** GPIOs a device may claim. */
    readonly gpio: readonly Gpio[];
    /** GPIOs that exist on the chip but are unusable on this board, with the reason. */
    readonly reserved: Readonly<Record<number, string>>;
    /**
     * Strapping pins: claiming one warns, since an external pull can change the boot mode. As the gate of an AC dimmer
     * it is an error.
     */
    readonly strapping: Readonly<Record<number, string>>;
    /**
     * Usable pins with an on-board function worth a warning (USB, console UART, on-board LED). As the gate of an AC
     * dimmer they are an error.
     */
    readonly shared: Readonly<Record<number, string>>;
    /** ADC1 capable pins. */
    readonly adc: readonly Gpio[];
    /** Peripheral instance limits. `acDimmer` is 0 on chips without MCPWM. */
    readonly limits: {
        readonly i2c: number;
        readonly uart: number;
        readonly rmtTx: number;
        readonly ledc: number;
        readonly acDimmer: number;
    };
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
    radios: ["wifi", "thread", "thread-mtd"],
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
    limits: { i2c: 2, uart: 1, rmtTx: 2, ledc: 6, acDimmer: 3 },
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
    limits: { i2c: 1, uart: 1, rmtTx: 2, ledc: 6, acDimmer: 0 },
} as const satisfies Board;

/** Espressif ESP32-H2-DevKitM-1 (ESP32-H2-MINI-1-N4, 4 MB flash). Thread and Bluetooth LE only: no Wi-Fi. */
const esp32h2_devkit = {
    id: "esp32h2-devkit",
    chip: "esp32h2",
    title: "ESP32-H2-DevKitM-1",
    flashSizeMb: 4,
    radios: ["thread", "thread-mtd"],
    gpio: range(0, 1, 2, 3, 4, 5, 8, 9, 10, 11, 12, 22, 23, 24, 25, 26, 27),
    reserved: {
        6: "not bonded out (SiP flash)",
        7: "not bonded out (SiP flash)",
        13: "32.768 kHz crystal (XTAL_32K_P)",
        14: "32.768 kHz crystal (XTAL_32K_N)",
        15: "SPI flash (in package)",
        16: "SPI flash (in package)",
        17: "SPI flash (in package)",
        18: "SPI flash (in package)",
        19: "SPI flash (in package)",
        20: "SPI flash (in package)",
        21: "SPI flash (in package)",
    },
    strapping: { 2: "MTMS", 3: "MTDO", 8: "boot mode (on-board RGB LED)", 9: "BOOT button", 25: "JTAG source" },
    shared: { 8: "on-board WS2812 RGB LED", 23: "UART0 RX (console)", 24: "UART0 TX (console)", 26: "USB D-", 27: "USB D+" },
    adc: range(1, 2, 3, 4, 5),
    limits: { i2c: 2, uart: 1, rmtTx: 2, ledc: 6, acDimmer: 3 },
} as const satisfies Board;

export const boards = { esp32c6_devkit, esp32c3_devkit, esp32h2_devkit } as const;

export type BoardKey = keyof typeof boards;

/** The 4 MB dual-OTA + logic partition layout (DESIGN.md §3) needs at least this much flash. */
export const MIN_FLASH_MB = 4;
