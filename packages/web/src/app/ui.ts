/** What is on the screen: the route, messages and questions. */

import { SerialConsole } from "../ui/console.ts";
import { errorMessage } from "../util/format.ts";
import { Store } from "./store.ts";

export const TABS = ["code", "device", "install", "logs", "settings"] as const;
export type Tab = (typeof TABS)[number];

export interface Route {
    /** The open device; without one, the list. */
    project?: string;
    tab: Tab;
}

export interface Toast {
    id: number;
    text: string;
    level: "info" | "warn" | "error";
    action?: { label: string; run(): void };
}

export interface Question {
    title: string;
    text: string;
    yes: string;
    no?: string;
    danger?: boolean;
    answer(yes: boolean): void;
}

interface Ui {
    route: Route;
    /** With a wide window, code and logs are always there, next to one of the others. */
    side: Exclude<Tab, "code" | "logs">;
    toasts: readonly Toast[];
    question: Question | undefined;
}

function parseRoute(hash: string): Route {
    const [, project, tab] = /^#\/([\w.-]+)(?:\/(\w+))?$/.exec(hash) ?? [];
    return { project, tab: TABS.find(t => t === tab) ?? "code" };
}

const start = parseRoute(location.hash);
export const ui = new Store<Ui>({ route: start, side: sideOf(start.tab) ?? "device", toasts: [], question: undefined });

function sideOf(tab: Tab) {
    return tab === "code" || tab === "logs" ? undefined : tab;
}

function show(route: Route) {
    ui.set({ route, side: sideOf(route.tab) ?? ui.get().side });
}

let cameFromList = false;

/** A device is a step in the history, so the back gesture of a phone leads to the list; its tabs are not. */
export function openDevice(project: string, tab: Tab = "code") {
    const hash = `#/${project}/${tab}`;
    if (ui.get().route.project) {
        history.replaceState(null, "", hash);
    } else {
        cameFromList = true;
        history.pushState(null, "", hash);
    }
    show({ project, tab });
}

export function openTab(tab: Tab) {
    const { project } = ui.get().route;
    if (project) {
        openDevice(project, tab);
    }
}

export function openList() {
    if (cameFromList) {
        history.back();
        return;
    }
    history.replaceState(null, "", "#");
    show({ tab: "code" });
}

window.addEventListener("popstate", () => {
    cameFromList = false;
    show(parseRoute(location.hash));
});

/* ---------------------------------------------------------------------------------------------------------------- */

export const sconsole = new SerialConsole();

const TOAST_MS = { info: 4000, warn: 7000, error: 9000 };
let nextToast = 1;

/** Only into the log. */
export const log = (text: string, level: Toast["level"] = "info") => sconsole.note(text, level);

export function notify(text: string, level: Toast["level"] = "info", action?: Toast["action"]) {
    log(text, level);
    const id = nextToast++;
    ui.set({ toasts: [...ui.get().toasts.filter(t => t.text !== text).slice(-2), { id, text, level, action }] });
    setTimeout(() => dismiss(id), TOAST_MS[level]);
}

export function dismiss(id: number) {
    ui.set({ toasts: ui.get().toasts.filter(t => t.id !== id) });
}

export const notifyError = (err: unknown) => notify(errorMessage(err), "error");

/** One at a time: a question that is replaced by another is answered with no. */
export function ask(question: Omit<Question, "answer">): Promise<boolean> {
    ui.get().question?.answer(false);
    return new Promise(resolve => {
        ui.set({
            question: {
                ...question,
                answer: yes => {
                    ui.set({ question: undefined });
                    resolve(yes);
                },
            },
        });
    });
}
