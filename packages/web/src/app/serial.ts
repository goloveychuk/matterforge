/** The board on the USB port of this computer. */

import { builtFile } from "../build/builder.ts";
import { BOARDS } from "../device-config.ts";
import { flashImages, FULL_FLASH_LAYOUT, nvsEraseImage, type FlashImage } from "../serial/flasher.ts";
import { SerialLink } from "../serial/link.ts";
import { TARGETS, type Mcu } from "../targets.ts";
import type { Onboarding } from "../ui/console.ts";
import { errorMessage, formatBytes } from "../util/format.ts";
import { homeAssistant, onServer, server, settings } from "./session.ts";
import { Store } from "./store.ts";
import { log, notify, notifyError, openTab, sconsole } from "./ui.ts";
import { ensureBuilt, workspace, type Built } from "./workspace.ts";

interface Serial {
    state: "disconnected" | "connected" | "monitoring" | "busy";
    detail: string;
    hasPort: boolean;
    /** What is written to a board right now. */
    flashing: { progress: number; text: string } | undefined;
    /** How the last time went. */
    flashed: { ok: boolean; text: string } | undefined;
    onboarding: Onboarding;
    /** Forget Matter fabrics and the Thread network when installing. */
    erase: boolean;
}

export const serial = new Store<Serial>({
    state: "disconnected",
    detail: "",
    hasPort: false,
    flashing: undefined,
    flashed: undefined,
    onboarding: {},
    erase: settings.get("factoryReset") === "1",
});

sconsole.onOnboarding = onboarding => serial.set({ onboarding });

const link = new SerialLink({
    onData: text => sconsole.write(text),
    onState: (state, detail = "") => serial.set({ state, detail, hasPort: !!link.port }),
});

export function setErase(erase: boolean) {
    settings.set("factoryReset", erase ? "1" : "0");
    serial.set({ erase });
}

/** False if none was chosen. */
export async function choosePort(): Promise<boolean> {
    try {
        await link.choose();
        return true;
    } catch (err) {
        if ((err as DOMException).name !== "NotFoundError") {
            notifyError(err); // else the dialog was closed
        }
        return false;
    }
}

export async function toggleConsole() {
    try {
        if (serial.get().state === "monitoring") {
            await link.stopMonitor();
            serial.set({ state: "connected", detail: link.info });
        } else if (link.port || (await choosePort())) {
            await link.startMonitor();
        }
    } catch (err) {
        notifyError(err);
    }
}

export const restartBoard = () => link.resetToApp().catch(notifyError);

/** Writes the open project to a board, after building it if needed. */
export async function installOverUsb() {
    // First, while the click still counts for the browser
    if (!link.port && !(await choosePort())) {
        return;
    }
    const { project } = workspace.get();
    const built = await ensureBuilt();
    if (!built || !project) {
        return;
    }
    let node: number | undefined;
    const done = await flash(built.target.chip, async () => {
        const images = serial.get().erase ? [nvsEraseImage()] : [];
        for (const { name, address } of FULL_FLASH_LAYOUT) {
            const file = builtFile(built, name);
            if (!file) {
                throw new Error(`the build has no ${name}`);
            }
            images.push({ name, address, data: await file.data() });
        }
        return async mac => {
            const board = onServer ? await joinFabric(project, built, mac) : undefined;
            node = board?.node;
            return board ? images.map(image => (image.name === "fctry.bin" ? { ...image, data: board.fctry } : image)) : images;
        };
    });
    if (!done) {
        return;
    }
    if (node !== undefined || homeAssistant) {
        void server.flashed(project, built, node).catch(err => log(`the first update of the board will not be a delta: ${errorMessage(err)}`, "warn"));
        log(homeAssistant ? "pair the board with Home Assistant: it then shows up here" : "pair the board with Home Assistant or Apple Home: it then also joins the MatterForge fabric by itself");
    }
    if (built.target.debug && serial.get().state !== "monitoring") {
        openTab("logs");
        await toggleConsole();
    }
}

/** The factory data that makes a board join the fabric by itself. No other file has that key. Nothing in Home Assistant. */
async function joinFabric(project: string, built: Built, mac: string) {
    try {
        return await server.prepareBoard(project, built, mac);
    } catch (err) {
        notify(`The board will not join the MatterForge fabric by itself: ${errorMessage(err)}`, "warn");
        return undefined;
    }
}

/** Forgets Matter fabrics and the Thread network, and nothing else. */
export async function factoryReset() {
    const { board } = workspace.get().config;
    const chip = TARGETS.find(t => board && t.chip === BOARDS[board].chip)?.chip;
    if (!chip) {
        notify("Set the board in device.ts first", "warn");
    } else if (link.port || (await choosePort())) {
        await flash(chip, async () => async () => [nvsEraseImage()]);
    }
}

/** `prepare` gets the files, and returns what to write to the board with a MAC address. */
async function flash(chip: Mcu, prepare: () => Promise<(mac: string) => Promise<FlashImage[]>>): Promise<boolean> {
    if (serial.get().flashing) {
        return false;
    }
    serial.set({ flashing: { progress: 0, text: "Getting the files…" }, flashed: undefined });
    try {
        const images = await prepare();
        serial.set({ flashing: { progress: 0, text: "Connecting to the board…" } });
        const result = await link.exclusive(port =>
            flashImages(
                port,
                images,
                {
                    log: line => log(`esptool: ${line}`),
                    progress: p => serial.set({ flashing: { progress: p.overall, text: `Writing ${p.image.name} (${p.index + 1} of ${p.count})` } }),
                },
                { usbSerialJtag: link.isUsbSerialJtag, chip },
            ),
        );
        const text = `Wrote ${formatBytes(result.bytes)} to ${result.chip} in ${(result.ms / 1000).toFixed(1)} s`;
        serial.set({ flashing: undefined, flashed: { ok: true, text } });
        notify(text);
        return true;
    } catch (err) {
        const text = `Writing to the board failed: ${errorMessage(err)}`;
        serial.set({ flashing: undefined, flashed: { ok: false, text } });
        log(text, "error");
        return false;
    }
}
