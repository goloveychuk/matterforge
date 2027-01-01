/**
 * Devices that this browser has kept for this address, from before the server kept them. Without their signing keys, the
 * boards take no more updates.
 */

import { DslEvaluator } from "./dsl/client.ts";
import { projectName, type ProjectsClient } from "./projects.ts";
import { exportKey, listProjectKeys, type KeyBackup } from "./storage/keys.ts";
import { TEMPLATES } from "./templates/index.ts";

export interface BrowserDevice {
    key: KeyBackup;
    /** Unknown if the device was renamed since. */
    device?: { source: string; target: string };
}

const MOVED = (project: string) => `matterforge.moved.${project}`;

export async function browserDevices(): Promise<BrowserDevice[]> {
    const keys = (await listProjectKeys().catch(() => [])).filter(key => !localStorage.getItem(MOVED(key.project)));
    if (!keys.length) {
        return [];
    }
    const devices = new Map<string, BrowserDevice["device"]>();
    const evaluator = new DslEvaluator();
    for (const { id, source: original, target } of TEMPLATES) {
        const source = localStorage.getItem(`matterforge.source.${id}`) ?? original;
        const result = await evaluator.evaluate(source);
        if (result.ok) {
            devices.set(result.ir.name, { source, target });
        }
    }
    evaluator.stop();
    return keys.map(key => ({ key: exportKey(key), device: devices.get(key.project) }));
}

/** The browser keeps its copy, but does not offer it again. */
export async function moveToServer({ key, device }: BrowserDevice, projects: ProjectsClient): Promise<string> {
    if (!device) {
        throw new Error("its device.ts is not in this browser");
    }
    const name = projectName(key.project);
    await projects.create(name, device.source, device.target);
    await projects.saveKey(name, key);
    localStorage.setItem(MOVED(key.project), "1");
    return name;
}
