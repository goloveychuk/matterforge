/**
 * Devices that this browser has kept for this address, from before the server kept them. Without their signing keys, the
 * boards take no more updates.
 */

import { DslEvaluator } from "./dsl/client.ts";
import { projectName, type ProjectsClient, type ProjectStore } from "./projects.ts";
import { exportKey, listProjectKeys, type KeyBackup } from "./storage/keys.ts";
import { TEMPLATES } from "./templates/index.ts";

export interface BrowserDevice {
    name: string;
    /** None if it was never built. */
    key?: KeyBackup;
    /** Unknown if the device was renamed since. */
    source?: string;
}

const MOVED = (name: string) => `matterforge.moved.${name}`;

export async function browserDevices(projects: Pick<ProjectStore, "list">): Promise<BrowserDevice[]> {
    const keys = await listProjectKeys().catch(() => []);
    const saved = await projects.list();
    if (!keys.length && !saved.length) {
        return [];
    }
    // A key is kept under the name that its device.ts makes
    const evaluator = new DslEvaluator();
    const nameOf = async (source: string) => {
        const result = await evaluator.evaluate(source);
        return result.ok ? result.ir.name : undefined;
    };
    const sources = new Map<string, string>();
    const devices: BrowserDevice[] = [];
    for (const { name, source } of saved) {
        const made = await nameOf(source);
        if (made && !sources.has(made) && keys.some(key => key.project === made)) {
            sources.set(made, source);
        } else {
            devices.push({ name, source });
        }
    }
    for (const { source } of keys.every(key => sources.has(key.project)) ? [] : TEMPLATES) {
        const made = await nameOf(source);
        if (made && !sources.has(made)) {
            sources.set(made, source);
        }
    }
    evaluator.stop();
    devices.unshift(...keys.map(key => ({ name: key.project, key: exportKey(key), source: sources.get(key.project) })));
    return devices.filter(({ name }) => !localStorage.getItem(MOVED(name)));
}

/** The browser keeps its copy, but does not offer it again. */
export async function moveToServer({ name, key, source }: BrowserDevice, projects: ProjectsClient): Promise<string> {
    if (source === undefined) {
        throw new Error("its device.ts is not in this browser");
    }
    const moved = projectName(name);
    await projects.create(moved, source);
    if (key) {
        await projects.saveKey(moved, key);
    }
    localStorage.setItem(MOVED(name), "1");
    return moved;
}
