/** The open project: its source in the editor, what the source makes, its key, and its builds. */

import type { DeviceBuildIR } from "@matterforge/sdk";
import type { Built as Result, ShowSteps, Step } from "../build/builder.ts";
import { WasmBuilder } from "../build/wasm-builder.ts";
import { adoptTarget, readConfig, writeConfig, type DeviceConfig } from "../device-config.ts";
import { DslEvaluator } from "../dsl/client.ts";
import type { Diagnostic } from "../dsl/evaluate.ts";
import { OpenProject } from "../projects.ts";
import {
    generateProjectKey,
    importKey,
    loadProjectKey,
    nextBundleSeq,
    regeneratePairingCredentials,
    useDefaultPairingCredentials,
    type ProjectKey,
} from "../storage/keys.ts";
import { chipLabel, RADIOS, targetById, targetFor, type Target } from "../targets.ts";
import { createEditor } from "../ui/editor.ts";
import { errorMessage, formatBytes } from "../util/format.ts";
import { refreshLibrary } from "./library.ts";
import { onServer, projects, server, settings } from "./session.ts";
import { Store } from "./store.ts";
import { ask, log, notify, notifyError } from "./ui.ts";

export const MATTER_TEST_VENDOR_ID = 0xfff1;

/** The last build that was started. */
export interface Build {
    running: boolean;
    debug: boolean;
    steps: readonly Step[];
    log: readonly string[];
    error?: string;
}

/** The last build that worked. */
export interface Built extends Result {
    target: Target;
    name: string;
    /** What it was made from. Unknown for one that the server made before the project was opened here. */
    from?: { source: string; productId: string; key: Pick<ProjectKey, "publicKey" | "passcode" | "discriminator"> };
}

interface Workspace {
    /** None while another one is being opened: nothing can be edited or built then. */
    project: string | undefined;
    save: { text: string; bad?: boolean };
    /** From the text, so it is there with an error in the rest of it too. */
    config: DeviceConfig;
    ir: DeviceBuildIR | undefined;
    diagnostics: readonly Diagnostic[];
    warnings: readonly string[];
    evalMs: number | undefined;
    key: ProjectKey | undefined;
    /** Matter ProductID in hex, if it is not made from the name. */
    productId: string;
    build: Build | undefined;
    built: Built | undefined;
    /** The source, key or product ID is not the one of `built` any more. */
    stale: boolean;
    /** Size of the SDK that the first build has to download. */
    download: number | undefined;
}

const EMPTY: Workspace = {
    project: undefined,
    save: { text: "" },
    config: {},
    ir: undefined,
    diagnostics: [],
    warnings: [],
    evalMs: undefined,
    key: undefined,
    productId: "",
    build: undefined,
    built: undefined,
    stale: false,
    download: undefined,
};

export const workspace = new Store<Workspace>(EMPTY);
const { get, set } = workspace;

/* ---------------------------------------------------------------------------------------------------------------- */
/* editor and evaluation                                                                                             */

const evaluator = new DslEvaluator();
let open: OpenProject | undefined;
let evalTimer: ReturnType<typeof setTimeout> | undefined;
let evalSeq = 0;
/** The source that `ir` or `diagnostics` is for. */
let evaluated: string | undefined;

export const editor = createEditor(
    () => {
        open?.edited();
        refreshStale();
        clearTimeout(evalTimer);
        evalTimer = setTimeout(() => void evaluate(), 350);
    },
    () => void build(false),
);

function refreshStale() {
    const { built, key, productId } = get();
    const from = built?.from;
    const sameKey = (a: Pick<ProjectKey, "publicKey" | "passcode" | "discriminator">) =>
        !key || (key.passcode === a.passcode && key.discriminator === a.discriminator && String(key.publicKey) === String(a.publicKey));
    const stale = !!built && !(from && from.source === editor.getSource() && from.productId === productId && sameKey(from.key));
    if (stale !== get().stale) {
        set({ stale });
    }
}

async function evaluate(): Promise<void> {
    clearTimeout(evalTimer);
    const seq = ++evalSeq;
    const source = editor.getSource();
    const result = await evaluator.evaluate(source);
    if (seq !== evalSeq) {
        return; // a newer edit is being evaluated
    }
    evaluated = source;
    set({ config: readConfig(source) });
    if (result.ok) {
        const { ir } = result;
        const target = targetFor(ir);
        const missing: Diagnostic[] = target
            ? []
            : [{ severity: "error", message: `There is no firmware for ${chipLabel(ir.board.split("-")[0])} with ${RADIOS[ir.radio].label} yet: choose another board or radio` }];
        set({ ir, diagnostics: missing, warnings: result.warnings, evalMs: result.ms });
        if (target) {
            wasm?.warmUp(target.id);
        }
        await refreshKey();
    } else {
        set({ ir: undefined, diagnostics: result.diagnostics, warnings: [], evalMs: result.ms });
    }
    editor.showDiagnostics(get().diagnostics, get().warnings);
}

/** False if the source is not in a form that this can change. */
export function changeConfig(config: DeviceConfig): boolean {
    const source = writeConfig(editor.getSource(), config);
    if (source === undefined) {
        return false;
    }
    editor.setSource(source);
    set({ config: readConfig(source) }); // now, for a second change before the evaluation
    return true;
}

/* ---------------------------------------------------------------------------------------------------------------- */
/* projects                                                                                                          */

let opening: Promise<unknown> = Promise.resolve();

/** False if it did not work, or if the project before it is still needed. */
export function openProject(name: string): Promise<boolean> {
    const opened = opening.then(() => openNow(name));
    opening = opened.catch(() => undefined);
    return opened;
}

async function openNow(name: string): Promise<boolean> {
    if (open?.name === name) {
        return true;
    }
    // A server goes on with it
    if (get().build?.running && !onServer) {
        notify(`"${open?.name}" is being built: wait for it to finish`, "warn");
        return false;
    }
    set({ project: undefined });
    try {
        await open?.close();
    } catch (err) {
        const discard = await ask({
            title: `Discard the changes to ${open?.name}?`,
            text: `They are not saved: ${errorMessage(err)}`,
            yes: "Discard",
            danger: true,
        });
        if (!discard) {
            set({ project: open?.name });
            return false;
        }
    }
    open = undefined;
    evaluated = undefined;
    evalSeq++;
    clearTimeout(evalTimer);
    set(EMPTY);
    let project;
    try {
        project = await projects.read(name);
    } catch (err) {
        notifyError(err);
        return false;
    }
    set({ ...EMPTY, project: name, config: readConfig(project.source), productId: settings.of(name, "productId") });
    editor.open(project.source);
    open = new OpenProject(projects, project, {
        getSource: editor.getSource,
        setSource: editor.setSource,
        keepMine: file =>
            ask({
                title: `${file}/device.ts was changed elsewhere too`,
                text: "Keep your version, or load the other one? Undo in the editor brings yours back.",
                yes: "Keep mine",
                no: "Load the other",
            }),
        state: (text, bad) => set({ save: { text, bad } }),
    });
    const adopted = adoptTarget(project.source, project.target);
    if (adopted !== project.source) {
        editor.setSource(adopted);
        log(`${name}: the radio is now "thread-mtd" in device.ts, as it was chosen next to the editor before`);
    }
    await evaluate();
    if (onServer) {
        void showLastBuild(open);
    }
    return true;
}

export async function removeProject(name: string): Promise<void> {
    if (open?.name === name) {
        if (get().build?.running) {
            throw new Error("It is being built: wait for that to finish");
        }
        open.discard();
        open = undefined;
        evalSeq++;
        clearTimeout(evalTimer);
        set(EMPTY);
    }
    try {
        await projects.remove(name);
    } finally {
        await refreshLibrary();
    }
}

const flush = () => void open?.flush().catch(() => undefined);
window.addEventListener("beforeunload", flush);
// Phones close pages without the event above
document.addEventListener("visibilitychange", () => document.hidden && flush());

/* ---------------------------------------------------------------------------------------------------------------- */
/* signing key                                                                                                       */

/** What the signing key is kept under. */
const keyName = () => (onServer ? open?.name : get().ir?.name);

async function refreshKey() {
    const name = keyName();
    if (name && get().key?.project !== name) {
        const key = await loadProjectKey(name).catch(() => undefined);
        if (name === keyName()) {
            set({ key });
            refreshStale();
        }
    }
}

function requireKeyName(): string {
    const name = keyName();
    if (!name) {
        throw new Error("Fix the errors in device.ts first: the key belongs to the name in it");
    }
    return name;
}

async function ensureKey(): Promise<ProjectKey> {
    const name = requireKeyName();
    // Not the one in the state: another tab can have replaced it
    let key = await loadProjectKey(name);
    if (!key) {
        key = await generateProjectKey(name);
        log(`made a signing key for "${name}": export a backup of it in Settings`, "warn");
    }
    set({ key });
    return key;
}

export async function newKey() {
    set({ key: await generateProjectKey(requireKeyName()) });
    refreshStale();
}

export async function importKeyBackup(text: string) {
    set({ key: await importKey(requireKeyName(), text) });
    refreshStale();
}

export async function newPairingCode(unique: boolean) {
    const key = await ensureKey();
    await (unique ? regeneratePairingCredentials(key) : useDefaultPairingCredentials(key));
    set({ key: { ...key } });
    refreshStale();
}

export function setProductId(productId: string) {
    const { project } = get();
    if (project) {
        settings.setOf(project, "productId", productId);
        set({ productId });
        refreshStale();
    }
}

/* ---------------------------------------------------------------------------------------------------------------- */
/* builds                                                                                                            */

const wasm = onServer
    ? undefined
    : new WasmBuilder({
          log: text => set({ build: get().build && { ...get().build!, log: [...get().build!.log, text] } }),
          sdk: (target, download) => {
              const { ir } = get();
              if (ir && target === targetFor(ir)?.id) {
                  set({ download });
              }
          },
      });

/** Whether there is something to build. The server evaluates the file itself, and can import more than this page. */
export const canBuild = (s: Workspace) => !!s.project && (onServer || (!!s.ir && !s.diagnostics.length));

/** Server mode: a board that gets the build as an update, and who wants to know how it goes. */
interface Receiver {
    node: number;
    show: ShowSteps;
}

async function run(project: OpenProject, debug: boolean, to?: Receiver): Promise<Built> {
    // On a server, another project can be opened before this is done
    const here = () => open === project;
    const patch = (patch: Partial<Build>) => {
        const { build } = get();
        if (here() && build) {
            set({ build: { ...build, ...patch } });
        }
    };
    const show: ShowSteps = steps => {
        patch({ steps });
        to?.show(steps);
    };
    set({ build: { running: true, debug, steps: [], log: [] } });
    try {
        const { result, from } = await (onServer ? buildOnServer(project, debug, show, to?.node) : buildHere(debug, show));
        const built: Built = { ...result, from, target: targetById(result.report.sdk), name: project.name };
        if (here()) {
            set({ built, download: undefined });
            refreshStale();
        }
        log(`built ${project.name}: firmware.bin ${formatBytes(built.report.firmwareBytes)}${debug ? " (debug)" : ""} in ${(built.totalMs / 1000).toFixed(1)} s`);
        patch({ running: false });
        return built;
    } catch (err) {
        const error = errorMessage(err);
        log(`the build of ${project.name} failed: ${error}`, "error");
        patch({ running: false, error });
        throw err;
    }
}

interface Made {
    result: Result;
    from: Built["from"];
}

async function buildOnServer(project: OpenProject, debug: boolean, show: ShowSteps, node?: number): Promise<Made> {
    const key = await ensureKey();
    await project.flush();
    // An edit from now on makes the build stale, also if it is saved before the server reads the file
    const from = { source: editor.getSource(), productId: get().productId, key };
    const result = await server.build(project.name, { debug, node }, show);
    // It has a new sequence
    void loadProjectKey(project.name).then(
        now => {
            if (open === project) {
                set({ key: now });
                refreshStale();
            }
        },
        () => undefined,
    );
    return { result, from };
}

async function buildHere(debug: boolean, show: ShowSteps): Promise<Made> {
    while (evaluated !== editor.getSource()) {
        await evaluate();
    }
    const { ir, diagnostics, productId } = get();
    const target = ir && targetFor(ir, debug);
    if (!ir || !target) {
        throw new Error(`device.ts has an error: ${diagnostics[0]?.message ?? "it makes no device"}`);
    }
    const source = editor.getSource();
    const key = await ensureKey();
    const product = parseInt(productId, 16);
    const { passcode, discriminator } = key;
    const from = { source, productId, key: { publicKey: key.publicKey, passcode, discriminator } };
    const request = {
        ir,
        target: target.id,
        seed: key.seed!,
        sequence: await nextBundleSeq(key),
        productId: Number.isNaN(product) ? undefined : product,
        passcode,
        discriminator,
    };
    return { result: await wasm!.build(request, show), from };
}

/** Resolves when it is done, with nothing if it failed. */
export async function build(debug: boolean): Promise<Built | undefined> {
    if (!open || !get().project || get().build?.running) {
        return undefined;
    }
    return run(open, debug).catch(() => undefined);
}

/** The last build if nothing changed since, or a new one. `debug`: by default like the last one. */
export async function ensureBuilt(debug = get().built?.target.debug ?? false): Promise<Built | undefined> {
    const { built, stale } = get();
    return built && !stale && built.target.debug === debug ? built : build(debug);
}

/** Server mode: builds a project, open or not, and sends the update to a board. That goes on when the page is closed. */
export async function buildFor(name: string, debug: boolean, to: Receiver): Promise<void> {
    if (open?.name !== name) {
        await server.build(name, { debug, node: to.node }, to.show);
        return;
    }
    if (get().build?.running) {
        throw new Error("It is being built already: try again after that");
    }
    await run(open, debug, to);
}

/** What the server built before, or is building: a page that started it can be closed. */
async function showLastBuild(project: OpenProject) {
    const current = () => open === project && (following || (!get().build && !get().built));
    let following = false;
    let asked = 0;
    const result = await server
        .last(project.name, steps => {
            // Asked again: it is not finished
            if (asked++ && current()) {
                following = true;
                set({ build: { running: true, debug: false, steps, log: [] } });
            }
        })
        .catch(err => {
            if (following && current()) {
                set({ build: { ...get().build!, running: false, error: errorMessage(err) } });
            } // else it failed before, and a new one tells why
        });
    if (result && current()) {
        const { build } = get();
        set({ built: { ...result, target: targetById(result.report.sdk), name: project.name }, build: build && { ...build, running: false } });
        refreshStale();
    }
}
