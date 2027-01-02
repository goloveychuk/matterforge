/**
 * What this page has to work with. With a server, Home Assistant or `matterforge serve`, that has the files and the keys, and
 * builds. Without one, like on the public site, all is in this browser.
 */

import { browserDevices, moveToServer, type BrowserDevice } from "../browser-devices.ts";
import { BrowserProjects } from "../browser-projects.ts";
import { ServerBuilder } from "../build/server-builder.ts";
import { FabricClient, FabricError, tokenFromHash } from "../ota/fabric.ts";
import { homeAssistantHost } from "../ota/host.ts";
import { ProjectsClient, type ProjectStore } from "../projects.ts";
import { detectSupport } from "../serial/compat.ts";
import { keepKeysOn } from "../storage/keys.ts";
import { TEMPLATES } from "../templates/index.ts";

export const settings = {
    get: (key: string) => localStorage.getItem(`matterforge.${key}`),
    set: (key: string, value: string) => localStorage.setItem(`matterforge.${key}`, value),
    /** Of one project. Older versions had one for all of them. */
    of: (project: string, key: string) => settings.get(`${key}.${project}`) ?? settings.get(key) ?? "",
    setOf: (project: string, key: string, value: string) => settings.set(`${key}.${project}`, value),
};

export const support = detectSupport();

const linkToken = tokenFromHash(location.hash);
if (linkToken) {
    settings.set("serverToken", linkToken);
    history.replaceState(null, "", location.pathname + location.search); // not into bookmarks and screenshots
}
const token = settings.get("serverToken") ?? "";

export const homeAssistant = homeAssistantHost();
export const fabric = new FabricClient(homeAssistant?.send ?? token);
export const server = new ServerBuilder(fabric);
export const serverProjects = new ProjectsClient(fabric);

async function findServer(): Promise<boolean> {
    if (homeAssistant) {
        return true;
    }
    if (!token && !["localhost", "127.0.0.1"].includes(location.hostname)) {
        return false;
    }
    return serverProjects.list().then(
        () => true,
        // Without the token, the page says so
        err => err instanceof FabricError && err.kind !== "offline",
    );
}

export const onServer = await findServer();
if (onServer) {
    keepKeysOn(serverProjects);
}
export const projects: ProjectStore = onServer ? serverProjects : new BrowserProjects(localStorage, TEMPLATES);

/** Server mode: what the browser still has from before. */
export const findInBrowser = () => browserDevices(new BrowserProjects(localStorage, TEMPLATES));
export const moveFromBrowser = (device: BrowserDevice) => moveToServer(device, serverProjects);
