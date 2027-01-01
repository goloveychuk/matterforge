/** The list of projects. */

import { readConfig, writeConfig, type DeviceConfig } from "../device-config.ts";
import { projectName, type ProjectInfo } from "../projects.ts";
import type { DeviceTemplate } from "../templates/index.ts";
import { errorMessage } from "../util/format.ts";
import { projects } from "./session.ts";
import { Store } from "./store.ts";

export const library = new Store<{ list: readonly ProjectInfo[] | undefined; error: string | undefined }>({ list: undefined, error: undefined });

export async function refreshLibrary(): Promise<void> {
    try {
        library.set({ list: await projects.list(), error: undefined });
    } catch (err) {
        library.set({ error: errorMessage(err) });
    }
}

/** The name that Home Assistant and Apple Home show. */
export const titleOf = (project: Pick<ProjectInfo, "name" | "source">) => readConfig(project.source).name ?? project.name;

/** Returns the name of the new project. */
export async function createProject(template: DeviceTemplate, config: DeviceConfig & { name: string }): Promise<string> {
    const name = projectName(config.name);
    if (!name) {
        throw new Error("The name needs a letter or a digit");
    }
    await projects.create(name, writeConfig(template.source, config) ?? template.source);
    await refreshLibrary();
    return name;
}

export async function linkBoard(project: string, node: number): Promise<void> {
    await projects.link(project, node);
    await refreshLibrary();
}
