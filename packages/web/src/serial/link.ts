/**
 * One Web Serial port shared by the live console and the flasher: the console owns it at 115200 baud until a flash
 * needs it, then gets it back afterwards. Survives USB-Serial/JTAG re-enumeration on reset (`connect` events).
 */

import { ESPRESSIF_VID, USB_JTAG_SERIAL_PID } from "esptool-js";

/** Espressif USB-Serial/JTAG, CP210x, CH34x, FTDI (same list as crates/mf-linker). */
export const ESP_USB_FILTERS: SerialPortFilter[] = [
    { usbVendorId: ESPRESSIF_VID },
    { usbVendorId: 0x10c4 },
    { usbVendorId: 0x1a86 },
    { usbVendorId: 0x0403 },
];

export const CONSOLE_BAUD = 115200;

export interface SerialLinkEvents {
    onData(text: string): void;
    onState(state: "disconnected" | "connected" | "monitoring" | "busy", detail?: string): void;
}

const sleep = (ms: number) => new Promise(r => setTimeout(r, ms));

export class SerialLink {
    port: SerialPort | undefined;
    #reader: ReadableStreamDefaultReader<Uint8Array> | undefined;
    #reading: Promise<void> | undefined;
    #busy = false;
    #wantMonitor = false;
    readonly #events: SerialLinkEvents;

    constructor(events: SerialLinkEvents) {
        this.#events = events;
        navigator.serial?.addEventListener("connect", ev => {
            const port = ev.target as SerialPort;
            if (this.#busy || !this.#wantMonitor) {
                return;
            }
            if (!this.port || sameDevice(this.port, port)) {
                this.port = port;
                void this.startMonitor().catch(() => undefined);
            }
        });
        navigator.serial?.addEventListener("disconnect", ev => {
            if (ev.target === this.port && !this.#busy) {
                this.#reader = undefined;
                this.#reading = undefined;
                this.#events.onState("disconnected", "device unplugged or re-enumerating");
            }
        });
    }

    get info(): string {
        const info = this.port?.getInfo();
        if (!info?.usbVendorId) {
            return "serial port";
        }
        const id = `${info.usbVendorId.toString(16).padStart(4, "0")}:${(info.usbProductId ?? 0).toString(16).padStart(4, "0")}`;
        return this.isUsbSerialJtag ? `ESP USB-Serial/JTAG (${id})` : `USB-UART bridge (${id})`;
    }

    get isUsbSerialJtag(): boolean {
        const info = this.port?.getInfo();
        return info?.usbVendorId === ESPRESSIF_VID && info.usbProductId === USB_JTAG_SERIAL_PID;
    }

    async choose(): Promise<SerialPort> {
        const port = await navigator.serial.requestPort({ filters: ESP_USB_FILTERS });
        await this.stopMonitor();
        this.port = port;
        this.#events.onState("connected", this.info);
        return port;
    }

    async startMonitor(): Promise<void> {
        this.#wantMonitor = true;
        if (!this.port || this.#busy || this.#reading) {
            return;
        }
        const port = this.port;
        if (!port.readable) {
            await port.open({ baudRate: CONSOLE_BAUD });
        }
        this.#events.onState("monitoring", this.info);
        const reader = port.readable!.getReader();
        this.#reader = reader;
        const decoder = new TextDecoder();
        this.#reading = (async () => {
            try {
                for (;;) {
                    const { value, done } = await reader.read();
                    if (done) {
                        break;
                    }
                    this.#events.onData(decoder.decode(value, { stream: true }));
                }
            } catch (err) {
                if (!this.#busy) {
                    this.#events.onState("disconnected", (err as Error).message);
                }
            } finally {
                reader.releaseLock();
            }
        })();
    }

    async stopMonitor(keepWanted = false): Promise<void> {
        this.#wantMonitor = keepWanted && this.#wantMonitor;
        const reader = this.#reader;
        this.#reader = undefined;
        if (reader) {
            await reader.cancel().catch(() => undefined);
        }
        await this.#reading?.catch(() => undefined);
        this.#reading = undefined;
        if (this.port?.readable || this.port?.writable) {
            await this.port.close().catch(() => undefined);
        }
    }

    /** Pulses EN (RTS) with IO0 (DTR) released: reboots into the application. */
    async resetToApp(): Promise<void> {
        if (!this.port) {
            return;
        }
        const wasMonitoring = this.#wantMonitor;
        await this.stopMonitor(true);
        await this.port.open({ baudRate: CONSOLE_BAUD });
        await hardResetPort(this.port, this.isUsbSerialJtag);
        await this.port.close();
        if (wasMonitoring) {
            await sleep(this.isUsbSerialJtag ? 600 : 50);
            await this.startMonitor().catch(() => undefined);
        }
    }

    /** Gives the port to `fn` (the flasher), then restores the console. */
    async exclusive<T>(fn: (port: SerialPort) => Promise<T>): Promise<T> {
        if (!this.port) {
            throw new Error("no serial port selected");
        }
        const wasMonitoring = this.#wantMonitor;
        await this.stopMonitor(true);
        this.#busy = true;
        this.#events.onState("busy", this.info);
        try {
            return await fn(this.port);
        } finally {
            this.#busy = false;
            if (wasMonitoring) {
                // USB-Serial/JTAG drops off the bus for a moment after the reset
                await sleep(this.isUsbSerialJtag ? 600 : 50);
                await this.startMonitor().catch(err => this.#events.onState("connected", `console: ${(err as Error).message}`));
            } else {
                this.#events.onState("connected", this.info);
            }
        }
    }

    write(text: string): Promise<void> {
        const writable = this.port?.writable;
        if (!writable) {
            return Promise.resolve();
        }
        const writer = writable.getWriter();
        return writer.write(new TextEncoder().encode(text)).finally(() => writer.releaseLock());
    }
}

function sameDevice(a: SerialPort, b: SerialPort): boolean {
    const x = a.getInfo();
    const y = b.getInfo();
    return x.usbVendorId === y.usbVendorId && x.usbProductId === y.usbProductId;
}

/**
 * esptool `HardReset` done right (esptool-js#279: 0.7.1's HardReset never asserts RTS, and Transport.setSignals()
 * re-asserts a stale DTR): drive both lines explicitly so EN is pulsed low while IO0 stays released.
 */
export async function hardResetPort(port: SerialPort, usbSerialJtag: boolean): Promise<void> {
    await port.setSignals({ dataTerminalReady: false, requestToSend: true }); // EN low, IO0 high
    await sleep(usbSerialJtag ? 200 : 100);
    await port.setSignals({ dataTerminalReady: false, requestToSend: false }); // EN high: boot the app
    if (usbSerialJtag) {
        await sleep(200);
    }
}
