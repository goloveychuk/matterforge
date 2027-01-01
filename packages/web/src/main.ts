import type { DeviceBuildIR } from "@matterforge/sdk";
import { DslEvaluator } from "./dsl/client.ts";
import type { Diagnostic } from "./dsl/evaluate.ts";
import { builtFile, type Built, type Step } from "./build/builder.ts";
import { ServerBuilder } from "./build/server-builder.ts";
import { WasmBuilder } from "./build/wasm-builder.ts";
import { FabricClient, FabricError, tokenFromHash, type FabricNode } from "./ota/fabric.ts";
import { homeAssistantHost } from "./ota/host.ts";
import { OpenProject, ProjectsClient } from "./projects.ts";
import { detectSupport, webSerialHint } from "./serial/compat.ts";
import { flashImages, FULL_FLASH_LAYOUT, nvsEraseImage, type FlashImage } from "./serial/flasher.ts";
import { SerialLink } from "./serial/link.ts";
import {
    ed25519Supported,
    backupKey,
    generateProjectKey,
    importKey,
    keepKeysOn,
    loadProjectKey,
    nextBundleSeq,
    regeneratePairingCredentials,
    useDefaultPairingCredentials,
    type ProjectKey,
} from "./storage/keys.ts";
import {
    DEFAULT_MATTER_DISCRIMINATOR,
    DEFAULT_MATTER_PASSCODE,
    DEFAULT_MATTER_PID,
    DEFAULT_MATTER_VID,
    encodeManualPairingCode,
    encodeMatterQrPayload,
    formatManualCode,
    renderQrSvg,
} from "./util/matter-qr.ts";
import { chipLabel, TARGETS, targetById, type TargetId } from "./targets.ts";
import { TEMPLATES } from "./templates/index.ts";
import { renderReport, renderSteps, TITLES } from "./ui/build-panel.ts";
import { SerialConsole } from "./ui/console.ts";
import { DevicesTab } from "./ui/devices.ts";
import { $, clear, h } from "./ui/dom.ts";
import { Home } from "./ui/home.ts";
import { createEditor } from "./ui/editor.ts";
import { renderTopology } from "./ui/topology.ts";
import { copyText } from "./util/clipboard.ts";
import { download, errorMessage, formatBytes, toHex } from "./util/format.ts";

const MATTER_TEST_VENDOR_ID = 0xfff1;
const support = detectSupport();

/* ---------------------------------------------------------------------------------------------------------------- */
/* state                                                                                                             */

const store = {
    get: (key: string) => localStorage.getItem(`matterforge.${key}`),
    set: (key: string, value: string) => localStorage.setItem(`matterforge.${key}`, value),
    del: (key: string) => localStorage.removeItem(`matterforge.${key}`),
};

const state = {
    templateId: store.get("template") ?? TEMPLATES[0].id,
    target: (store.get("target") as TargetId | null) ?? TEMPLATES[0].target,
    ir: undefined as DeviceBuildIR | undefined,
    diagnostics: [] as Diagnostic[],
    warnings: [] as string[],
    evalMs: undefined as number | undefined,
    key: undefined as ProjectKey | undefined,
    building: false,
    steps: [] as readonly Step[],
    log: [] as string[],
    built: undefined as Built | undefined,
    /** Name and target of what `built` was made from. */
    builtFor: undefined as string | undefined,
    builtTarget: undefined as TargetId | undefined,
    error: undefined as string | undefined,
    flash: { busy: false, progress: 0, status: "" },
    productId: store.get("productId") ?? "",
    factoryReset: store.get("factoryReset") === "1",
    sdkStatus: "",
};
if (!TEMPLATES.some(t => t.id === state.templateId)) {
    state.templateId = TEMPLATES[0].id;
}
if (!TARGETS.some(t => t.id === state.target)) {
    state.target = "esp32c6-wifi";
}

/* ---------------------------------------------------------------------------------------------------------------- */
/* mode: with a server (Home Assistant, or `matterforge serve`), it has the files and builds; else, all is in this tab */

const linkToken = tokenFromHash(location.hash);
if (linkToken) {
    store.set("serverToken", linkToken);
    history.replaceState(null, "", location.pathname + location.search); // not into bookmarks and screenshots
}
const homeAssistant = homeAssistantHost();
const serverToken = store.get("serverToken") ?? "";
const fabric = new FabricClient(homeAssistant?.send ?? serverToken);
const projects = new ProjectsClient(fabric);
async function hasServer(): Promise<boolean> {
    if (homeAssistant) {
        return true;
    }
    if (!serverToken && !["localhost", "127.0.0.1"].includes(location.hostname)) {
        return false;
    }
    return projects.list().then(
        () => true,
        // Without the token, the page says so
        err => err instanceof FabricError && err.kind !== "offline",
    );
}
const serverMode = await hasServer();
let project: OpenProject | undefined;
/** The project has no target yet: the board and radio in its source decide. */
let chooseTarget = false;
/** What the signing key is kept under. */
const keyName = () => project?.name ?? state.ir?.name;
if (serverMode) {
    keepKeysOn(projects);
}

/* ---------------------------------------------------------------------------------------------------------------- */
/* editor + live evaluation                                                                                          */

const evaluator = new DslEvaluator();
let evalTimer: ReturnType<typeof setTimeout> | undefined;
let evalSeq = 0;

const editor = createEditor(
    $("#editor"),
    source => {
        if (serverMode) {
            project?.edited();
        } else {
            store.set(`source.${state.templateId}`, source);
        }
        scheduleEval();
    },
    () => void startBuild(),
);

function scheduleEval() {
    clearTimeout(evalTimer);
    evalTimer = setTimeout(() => void runEval(), 350);
}

async function runEval() {
    clearTimeout(evalTimer);
    const seq = ++evalSeq;
    const result = await evaluator.evaluate(editor.getSource());
    if (seq !== evalSeq) {
        return; // a newer edit is being evaluated
    }
    state.evalMs = result.ms;
    if (result.ok) {
        state.ir = result.ir;
        state.diagnostics = [];
        state.warnings = result.warnings;
        if (chooseTarget) {
            chooseTarget = false;
            setTarget(defaultTarget(result.ir));
        }
        void refreshKey();
    } else {
        state.diagnostics = result.diagnostics;
        state.warnings = [];
        state.ir = undefined;
    }
    editor.showDiagnostics(state.diagnostics, state.warnings);
    renderTopologyTab();
    renderHeader();
}

function loadTemplate(id: string, fresh = false) {
    const template = TEMPLATES.find(t => t.id === id) ?? TEMPLATES[0];
    state.templateId = template.id;
    store.set("template", template.id);
    const saved = fresh ? null : store.get(`source.${template.id}`);
    if (fresh) {
        store.del(`source.${template.id}`);
    }
    editor.setSource(saved ?? template.source);
}

/* ---------------------------------------------------------------------------------------------------------------- */
/* building                                                                                                          */

const server = new ServerBuilder(fabric);
const wasm = serverMode
    ? undefined
    : new WasmBuilder({
          log: text => {
              state.log.push(text);
              renderBuildTab();
          },
          sdk: (target, text) => {
              if (target === state.target) {
                  state.sdkStatus = text;
                  renderHeader();
              }
          },
      });

async function ensureKey(): Promise<ProjectKey> {
    const name = keyName()!;
    let key = await loadProjectKey(name);
    if (!key) {
        key = await generateProjectKey(name);
        sconsole.note(`generated a new Ed25519 signing key for "${name}" — export a backup from the Signing key tab`, "warn");
    }
    state.key = key;
    renderKeysTab();
    return key;
}

async function startBuild() {
    // The server evaluates the file itself, and can import more than this page
    if (state.building || (!state.ir && !project)) {
        return;
    }
    selectTab("build");
    await runBuild(async show => {
        if (project) {
            await project.flush();
            return server.build(project.name, { target: state.target }, show);
        }
        const key = await ensureKey();
        const productId = parseInt(state.productId, 16);
        return wasm!.build(
            {
                ir: state.ir!,
                target: state.target,
                seed: key.seed!,
                sequence: await nextBundleSeq(key),
                productId: Number.isFinite(productId) ? productId : undefined,
                passcode: key.passcode,
                discriminator: key.discriminator,
            },
            show,
        );
    });
}

/** Shows a build as it goes, and keeps its result for flashing. */
async function runBuild(build: (show: (steps: readonly Step[]) => void) => Promise<Built | undefined>) {
    const builtFor = project?.name ?? state.ir?.name;
    const target = state.target;
    Object.assign(state, { building: true, error: undefined, built: undefined, builtFor: undefined, log: [], steps: [] });
    renderBuildTab();
    renderHeader();
    try {
        const built = await build(steps => {
            state.steps = steps;
            renderBuildTab();
        });
        if (built) {
            Object.assign(state, { built, builtFor, builtTarget: target });
            sconsole.note(`built: firmware.bin ${formatBytes(built.report.firmwareBytes)} in ${(built.totalMs / 1000).toFixed(1)} s`);
        }
    } catch (err) {
        state.error = errorMessage(err);
    }
    state.building = false;
    renderBuildTab();
    renderFlashTab();
    renderHeader();
}

/* ---------------------------------------------------------------------------------------------------------------- */
/* serial                                                                                                            */

const sconsole = new SerialConsole();
$("#console").append(sconsole.element);

/* Drag the console's top edge to resize it (height persisted; double-click restores the default). */
function initConsoleResizer() {
    const layout = document.querySelector<HTMLElement>(".layout")!;
    const handle = $("#console-resizer");
    const MIN = 80;
    const maxHeight = () => Math.max(MIN, window.innerHeight - 48 - 120); // keep the editor usable
    const apply = (px: number | null, persist = true) => {
        if (px === null) {
            layout.style.removeProperty("--console-h");
            if (persist) store.del("consoleHeight");
            return;
        }
        const clamped = Math.round(Math.min(Math.max(px, MIN), maxHeight()));
        layout.style.setProperty("--console-h", `${clamped}px`);
        if (persist) store.set("consoleHeight", String(clamped));
    };
    const current = () => handle.parentElement!.getBoundingClientRect().height;

    const saved = Number(store.get("consoleHeight"));
    if (saved > 0) apply(saved, false);

    handle.addEventListener("pointerdown", e => {
        e.preventDefault();
        handle.setPointerCapture(e.pointerId);
        const startY = e.clientY;
        const startH = current();
        handle.classList.add("dragging");
        document.body.classList.add("resizing");
        const move = (ev: PointerEvent) => apply(startH + (startY - ev.clientY), false);
        const up = () => {
            handle.removeEventListener("pointermove", move);
            handle.classList.remove("dragging");
            document.body.classList.remove("resizing");
            apply(current());
        };
        handle.addEventListener("pointermove", move);
        handle.addEventListener("pointerup", up, { once: true });
        handle.addEventListener("pointercancel", up, { once: true });
    });
    handle.addEventListener("dblclick", () => apply(null));
    handle.addEventListener("keydown", e => {
        const step = e.shiftKey ? 80 : 20;
        if (e.key === "ArrowUp") apply(current() + step);
        else if (e.key === "ArrowDown") apply(current() - step);
        else return;
        e.preventDefault();
    });
    window.addEventListener("resize", () => {
        const s = Number(store.get("consoleHeight"));
        if (s > 0) apply(s, false);
    });
}
initConsoleResizer();

const link = new SerialLink({
    onData: text => sconsole.write(text),
    onState: (s, detail) => {
        $("#serial-state").textContent = `${s}${detail ? ` · ${detail}` : ""}`;
        $("#console-connect").textContent = s === "monitoring" ? "Disconnect" : "Connect";
        renderFlashTab();
    },
});

async function connectConsole() {
    try {
        if (link.port && $("#console-connect").textContent === "Disconnect") {
            await link.stopMonitor();
            $("#serial-state").textContent = `connected · ${link.info}`;
            $("#console-connect").textContent = "Connect";
            return;
        }
        if (!link.port) {
            await link.choose();
        }
        await link.startMonitor();
    } catch (err) {
        sconsole.note(errorMessage(err), "error");
    }
}

async function flash(kind: "full" | "reset") {
    const { built } = state;
    if (state.flash.busy || (kind === "full" && !built)) {
        return;
    }
    let node: number | undefined;
    state.flash = { busy: true, progress: 0, status: "connecting to the ROM bootloader…" };
    try {
        if (!link.port) {
            await link.choose();
        }
        renderFlashTab();
        const images: FlashImage[] = [];
        if (kind === "reset" || state.factoryReset) {
            images.push(nvsEraseImage());
        }
        if (kind === "full") {
            for (const { name, address } of FULL_FLASH_LAYOUT) {
                const file = builtFile(built, name);
                if (!file) {
                    throw new Error(`the build has no ${name}`);
                }
                images.push({ name, address, data: await file.data() });
            }
        }
        /** In server mode, the board gets what makes it join the fabric by itself. No other file has that key. */
        const forBoard = async (mac: string): Promise<FlashImage[]> => {
            if (kind !== "full" || !project || !built) {
                return images;
            }
            try {
                const board = await server.prepareBoard(project.name, built, mac);
                node = board.node;
                return images.map(image => (image.name === "fctry.bin" ? { ...image, data: board.fctry } : image));
            } catch (err) {
                sconsole.note(`the board will not join the MatterForge fabric by itself: ${errorMessage(err)}`, "warn");
                return images;
            }
        };
        const result = await link.exclusive(port =>
            flashImages(
                port,
                forBoard,
                {
                    log: line => sconsole.note(`esptool: ${line}`),
                    progress: p => {
                        state.flash.progress = p.overall;
                        state.flash.status = `${p.image.name} @ 0x${p.image.address.toString(16).toUpperCase()}: ${Math.round((p.written / p.total) * 100)}% (${p.index + 1}/${p.count})`;
                        renderFlashProgress();
                    },
                },
                { usbSerialJtag: link.isUsbSerialJtag, chip: targetById(state.builtTarget ?? state.target).chip },
            ),
        );
        state.flash = { busy: false, progress: 1, status: `flashed ${formatBytes(result.bytes)} to ${result.chip} in ${(result.ms / 1000).toFixed(1)} s` };
        sconsole.note(state.flash.status);
        if (node !== undefined && project && built) {
            void server.flashed(project.name, built, node).catch(err => sconsole.note(`its first update will not be a delta: ${errorMessage(err)}`, "warn"));
            sconsole.note("pair the board with Home Assistant or Apple Home: it then also joins the MatterForge fabric by itself");
        }
    } catch (err) {
        state.flash = { busy: false, progress: 0, status: `flash failed: ${errorMessage(err)}` };
        sconsole.note(state.flash.status, "error");
    }
    renderFlashTab();
}

/* ---------------------------------------------------------------------------------------------------------------- */
/* devices on Matter                                                                                                 */

const home = serverMode
    ? new Home($("#home-projects"), projects, {
          open: name => void openProject(name),
          changed: () => devices?.render(),
          note: homeNote,
      })
    : undefined;
const devices = home
    ? new DevicesTab($("#home-devices"), {
          client: fabric,
          note: homeNote,
          actions: (node, idle) => deviceActions(home, node, idle),
      })
    : undefined;

function homeNote(text: string, level?: "warn" | "error") {
    sconsole.note(text, level);
    clear($("#home-note"), h("div", { class: level === "error" ? "diag errors" : level === "warn" ? "diag warnings" : "diag" }, text));
}

function deviceActions(list: Home, node: FabricNode, idle: boolean): Node[] {
    const runs = list.projects.find(p => p.nodes.includes(node.id));
    if (!runs) {
        const link = async (name: string) => {
            await projects.link(name, node.id).catch(err => homeNote(errorMessage(err), "error"));
            await list.refresh();
        };
        return [
            h(
                "select",
                { "aria-label": `What ${node.name} runs`, onchange: (ev: Event) => void link((ev.target as HTMLSelectElement).value) },
                h("option", { value: "" }, "Which device.ts does it run?"),
                list.projects.map(p => h("option", { value: p.name }, p.name)),
            ),
        ];
    }
    return [
        h("button", { class: "btn small primary", disabled: !idle, title: "Builds it and sends the update", onclick: () => void updateDevice(runs.name, node) }, "Update"),
        h("button", { class: "btn small", onclick: () => void openProject(runs.name) }, `Edit ${runs.name}`),
    ];
}

/* ---------------------------------------------------------------------------------------------------------------- */
/* projects                                                                                                          */

function showHome() {
    document.body.dataset.view = "home";
    history.replaceState(null, "", "#");
    devices?.setVisible(true);
    void home?.refresh();
}

function showEditor(name: string) {
    document.body.dataset.view = "ide";
    history.replaceState(null, "", `#/${name}`);
    devices?.setVisible(false);
}

/** False if something is still to be saved or built. */
async function closeProject(): Promise<boolean> {
    if (state.building) {
        homeNote("a build is running: wait for it to finish", "warn");
        return false;
    }
    try {
        await project?.close();
    } catch (err) {
        if (!confirm(`device.ts of "${project?.name}" is not saved: ${errorMessage(err)}\n\nDiscard the changes?`)) {
            return false;
        }
    }
    project = undefined;
    return true;
}

async function openProject(name: string): Promise<boolean> {
    if (project?.name === name) {
        showEditor(name);
        return true;
    }
    if (!(await closeProject())) {
        return false;
    }
    let source;
    try {
        source = await projects.read(name);
    } catch (err) {
        homeNote(errorMessage(err), "error");
        return false;
    }
    Object.assign(state, { ir: undefined, key: undefined, built: undefined, builtFor: undefined, error: undefined, log: [], steps: [] });
    clear($("#home-note"));
    $("#file").textContent = `${name}/device.ts`;
    const known = TARGETS.find(t => t.id === source.target);
    chooseTarget = !known;
    if (known) {
        setTarget(known.id, false);
    }
    project = new OpenProject(projects, source, {
        getSource: () => editor.getSource(),
        setSource: text => editor.setSource(text),
        keepMine: file => confirm(`${file}/device.ts was also changed elsewhere.\n\nOK keeps your version. Cancel loads the other one; undo brings yours back.`),
        state: (text, bad) => {
            $("#save-state").textContent = text;
            $("#save-state").classList.toggle("bad-text", !!bad);
        },
    });
    showEditor(name);
    renderBuildTab();
    renderFlashTab();
    renderKeysTab();
    renderHeader();
    await runEval();
    // What the server has built before can be flashed, and what it builds now is shown
    const opened = project;
    void server.last(name, () => undefined).then(
        built => {
            if (built && project === opened && !state.building && !state.built) {
                Object.assign(state, { built, builtFor: name, builtTarget: state.target });
                renderBuildTab();
                renderFlashTab();
                renderHeader();
            }
        },
        () => undefined, // it failed, and a new one tells why
    );
    return true;
}

/** The server builds and sends it, also if this page is closed. */
async function updateDevice(name: string, node: FabricNode) {
    await devices?.work(node, async show => {
        if (project?.name === name) {
            await project.flush();
        }
        await server.build(name, { node: node.id }, steps => {
            const step = steps.at(-1);
            show(step ? `${TITLES[step.step]}${step.detail ? `: ${step.detail}` : "…"}` : "waiting for another build…");
        });
    });
}

/** The plain SDK for the board and radio in the source. */
function defaultTarget(ir: DeviceBuildIR): TargetId {
    return (TARGETS.find(t => ir.board.startsWith(t.chip) && t.radio === ir.radio) ?? TARGETS[0]).id;
}

/* ---------------------------------------------------------------------------------------------------------------- */
/* rendering                                                                                                         */

function selectTab(tab: string) {
    for (const btn of document.querySelectorAll<HTMLButtonElement>("#tabs button")) {
        btn.classList.toggle("active", btn.dataset.tab === tab);
    }
    for (const body of document.querySelectorAll<HTMLElement>(".tab-body")) {
        body.hidden = body.id !== `tab-${tab}`;
    }
}

function renderHeader() {
    const status = $("#status");
    const chips = [];
    if (state.diagnostics.some(d => d.severity === "error")) {
        chips.push(h("span", { class: "badge bad" }, `${state.diagnostics.length} error${state.diagnostics.length > 1 ? "s" : ""}`));
    } else if (state.ir) {
        chips.push(h("span", { class: "badge ok" }, `${state.ir.endpoints.length} endpoints · ${state.ir.lambdas.length} lambdas`));
    }
    if (state.building) {
        chips.push(h("span", { class: "badge run" }, "building…"));
    } else if (state.error) {
        chips.push(h("span", { class: "badge bad", title: state.error }, "build failed"));
    } else if (state.built) {
        chips.push(h("span", { class: "badge ok" }, `firmware.bin ${formatBytes(state.built.report.firmwareBytes)}`));
    }
    if (state.sdkStatus) {
        chips.push(h("span", { class: "badge" }, state.sdkStatus));
    }
    clear(status, chips);
    ($("#build") as HTMLButtonElement).disabled = state.building || (!state.ir && !project);
}

function renderTopologyTab() {
    clear(
        $("#tab-topology"),
        renderTopology({ ir: state.ir, diagnostics: state.diagnostics, warnings: state.warnings, evalMs: state.evalMs, target: targetById(state.target) }),
    );
}

function renderBuildTab() {
    clear(
        $("#tab-build"),
        h(
            "div",
            { class: "build" },
            h(
                "div",
                { class: "build-head" },
                h("div", null, h("h2", null, state.ir ? `${state.ir.displayName} → ${state.target}` : "Build"), h("div", { class: "dim small" }, serverMode ? "The server builds it. That goes on if you close this page." : "Everything runs in this tab: no server, no toolchain install.")),
                h("button", { class: "btn primary", disabled: state.building || (!state.ir && !project), onclick: () => void startBuild() }, state.building ? "Building…" : "Build"),
            ),
            state.error ? h("pre", { class: "diag errors" }, state.error) : null,
            state.steps.length || state.building ? renderSteps(state.steps) : state.built ? null : h("div", { class: "empty" }, "Press Build (Ctrl/⌘+Enter)."),
            state.built ? renderReport(state.built, err => sconsole.note(errorMessage(err), "error")) : null,
            state.log.length ? h("details", { class: "log" }, h("summary", null, `log (${state.log.length})`), h("pre", null, state.log.join("\n"))) : null,
        ),
    );
}

function renderFlashProgress() {
    const bar = document.querySelector<HTMLProgressElement>("#flash-progress");
    const label = document.querySelector<HTMLElement>("#flash-status");
    if (bar) {
        bar.value = state.flash.progress;
    }
    if (label) {
        label.textContent = state.flash.status;
    }
}

function renderFlashTab() {
    const serialHint = webSerialHint(support);
    const built = !!state.built;
    const stale = built && state.builtFor !== (project?.name ?? state.ir?.name);
    const busy = state.flash.busy;
    const updateOta = builtFile(state.built, "update.ota");

    const passcode = state.key?.passcode ?? DEFAULT_MATTER_PASSCODE;
    const discriminator = state.key?.discriminator ?? DEFAULT_MATTER_DISCRIMINATOR;
    const manualRaw = encodeManualPairingCode(discriminator, passcode);
    const manualFormatted = formatManualCode(manualRaw);
    const qrPayload = encodeMatterQrPayload(DEFAULT_MATTER_VID, DEFAULT_MATTER_PID, discriminator, passcode, 0x02);
    const isDefaultCreds = passcode === DEFAULT_MATTER_PASSCODE && discriminator === DEFAULT_MATTER_DISCRIMINATOR;
    const qrHost = h("div", { class: "qr-box" }, h("span", { class: "dim small" }, "rendering…"));
    void renderQrSvg(qrPayload)
        .then(svg => {
            qrHost.innerHTML = svg;
        })
        .catch(() => {
            qrHost.textContent = qrPayload;
        });

    const regenPairing = async () => {
        if (!state.ir) return;
        const key = await ensureKey();
        await regeneratePairingCredentials(key);
        sconsole.note(`new Matter pairing code for "${key.project}": ${formatManualCode(encodeManualPairingCode(key.discriminator, key.passcode))} — rebuild & full-flash to write fctry.bin`);
        renderFlashTab();
        renderKeysTab();
    };
    const resetDefaultPairing = async () => {
        if (!state.ir) return;
        const key = await ensureKey();
        await useDefaultPairingCredentials(key);
        sconsole.note(`switched "${key.project}" to default CSA test code 3497-011-2332 — rebuild & full-flash to write fctry.bin`);
        renderFlashTab();
        renderKeysTab();
    };

    clear(
        $("#tab-flash"),
        h(
            "div",
            { class: "flash" },
            h("h2", null, "Matter pairing code"),
            h(
                "div",
                { class: "qr-card" },
                qrHost,
                h(
                    "div",
                    { class: "qr-meta" },
                    h("div", { class: "qr-manual-row" }, h("span", { class: "qr-manual" }, manualFormatted), h("button", { class: "btn small ghost", onclick: () => void copyText(manualRaw) }, "Copy")),
                    h("div", { class: "qr-payload-row" }, h("code", { class: "mono small" }, qrPayload), h("button", { class: "btn small ghost", onclick: () => void copyText(qrPayload) }, "Copy")),
                    h(
                        "div",
                        { class: "dim small mono" },
                        `PIN ${passcode} · Disc ${discriminator} (0x${discriminator.toString(16).toUpperCase().padStart(3, "0")}) · VID 0x${DEFAULT_MATTER_VID.toString(16).toUpperCase()} · PID 0x${DEFAULT_MATTER_PID.toString(16).toUpperCase()}`,
                    ),
                    h(
                        "div",
                        { class: "dim small" },
                        state.key
                            ? isDefaultCreds
                                ? "Using default test credentials (works even without flashing fctry.bin)."
                                : "Unique per-device code written into fctry.bin on Full Flash."
                            : "Default test code (build once or click Regenerate for a unique per-device code).",
                    ),
                    h(
                        "div",
                        { class: "flash-actions" },
                        h("button", { class: "btn small", disabled: !state.ir || busy, onclick: () => void regenPairing() }, "Regenerate unique"),
                        h("button", { class: "btn small ghost", disabled: !state.ir || busy || isDefaultCreds, onclick: () => void resetDefaultPairing() }, "Use default test"),
                    ),
                ),
            ),

            h("h2", null, "USB flashing (Web Serial)"),
            serialHint ? h("div", { class: "diag warnings" }, serialHint) : null,
            !built ? h("div", { class: "diag" }, "Build first: flashing uses the artifacts of the last build.") : null,
            stale ? h("div", { class: "diag warnings" }, `The last build is for "${state.builtFor}", the editor holds "${state.ir?.name}": rebuild before flashing.`) : null,
            h(
                "div",
                { class: "row" },
                h("button", { class: "btn", disabled: !support.webSerial || busy, onclick: () => void link.choose().catch(err => sconsole.note(errorMessage(err), "error")) }, link.port ? "Change device" : "Select device"),
                h("span", { class: "dim small" }, link.port ? link.info : `${chipLabel(targetById(state.target).chip)} USB-Serial/JTAG or USB-UART`),
            ),
            h(
                "div",
                { class: "flash-actions" },
                h(
                    "button",
                    { class: "btn primary", disabled: !support.webSerial || !built || busy, onclick: () => void flash("full"), title: FULL_FLASH_LAYOUT.map(f => `0x${f.address.toString(16).toUpperCase()} ${f.name}`).join("\n") },
                    "Full flash",
                ),
                h(
                    "button",
                    { class: "btn ghost", disabled: !support.webSerial || busy, onclick: () => void flash("reset"), title: "Erase the nvs partition (0x9000, 52 KiB) only" },
                    "Factory reset",
                ),
            ),
            h(
                "label",
                { class: "field" },
                h("input", {
                    type: "checkbox",
                    checked: state.factoryReset,
                    onchange: (e: Event) => {
                        state.factoryReset = (e.target as HTMLInputElement).checked;
                        store.set("factoryReset", state.factoryReset ? "1" : "0");
                    },
                }),
                " Factory reset on full flash (forget Matter fabrics and the Thread network)",
            ),
            h(
                "div",
                { class: "dim small" },
                "Full flash: 0x0 bootloader · 0x8000 partition table · 0x16000 ota_data · 0x18000 fctry.bin · 0x20000 firmware.bin · 0x3E0000 logic.lbc. ",
                "A device that is still paired to a controller does not advertise over BLE: factory reset it before pairing again.",
            ),
            h("progress", { id: "flash-progress", max: 1, value: state.flash.progress, class: busy ? "active" : "" }),
            h("div", { id: "flash-status", class: "small mono" }, state.flash.status),

            h("h2", null, "Update over Matter"),
            h(
                "div",
                { class: "dim small" },
                home
                    ? "Boards that run already, on Wi-Fi or Thread, get updates from the list of devices."
                    : "In server mode, MatterForge updates boards that run already, on Wi-Fi or Thread: install its Home Assistant integration, or run `matterforge serve`. Other Matter apps can take the file below.",
            ),
            h(
                "div",
                { class: "flash-actions" },
                h("button", { class: "btn", disabled: !updateOta, onclick: () => void updateOta?.data().then(data => download(`${state.builtFor}-update.ota`, data), err => sconsole.note(errorMessage(err), "error")) }, "Download update.ota"),
            ),
            h(
                "div",
                { class: "dim small" },
                "CSA Matter OTA image (0x1BEEF11E) for Home Assistant's Matter Server dashboard or any OTA provider — works for Thread devices. ",
                "The whole update: only MatterForge itself sends deltas.",
            ),
            serverMode
                ? null
                : h(
                "label",
                { class: "field" },
                "Product ID (hex) ",
                h("input", {
                    value: state.productId,
                    placeholder: state.built ? state.built.report.productId.toString(16) : "auto from name",
                    size: 8,
                    oninput: (ev: Event) => {
                        state.productId = (ev.target as HTMLInputElement).value.trim();
                        store.set("productId", state.productId);
                    },
                }),
                h("span", { class: "dim small" }, ` vendor 0x${MATTER_TEST_VENDOR_ID.toString(16).toUpperCase()} (CSA test VID)`),
            ),
        ),
    );
}

function renderKeysTab() {
    const key = state.key;
    const name = keyName();
    const exportBackup = () => {
        if (key) {
            void backupKey(key).then(
                backup => download(`${key.project}.matterforge-key.json`, JSON.stringify(backup, null, 2), "application/json"),
                err => sconsole.note(errorMessage(err), "error"),
            );
        }
    };
    const importBackup = () => {
        if (!name) {
            return;
        }
        const input = h("input", { type: "file", accept: ".json,.key,application/json,text/plain" });
        input.onchange = async () => {
            const file = input.files?.[0];
            if (!file) {
                return;
            }
            try {
                state.key = await importKey(name, await file.text());
                sconsole.note(`imported the signing key for "${name}" (public ${toHex(state.key.publicKey).slice(0, 16)}…)`);
            } catch (err) {
                sconsole.note(`key import failed: ${errorMessage(err)}`, "error");
            }
            renderKeysTab();
        };
        input.click();
    };
    const regenerate = async () => {
        if (!name) {
            return;
        }
        if (key && !confirm(`Replace the signing key of "${name}"? Devices provisioned with the current public key will reject every new bundle until re-flashed (fctry.bin). Export a backup first.`)) {
            return;
        }
        state.key = await generateProjectKey(name);
        renderKeysTab();
    };
    clear(
        $("#tab-keys"),
        h(
            "div",
            { class: "keys" },
            h("h2", null, `Ed25519 signing key${name ? ` · ${name}` : ""}`),
            h(
                "div",
                { class: "dim small" },
                "Signs logic.lbc and the OTA envelopes; the public half goes into fctry.bin. ",
                serverMode ? `Kept on the server, in ${name ?? "the folder"}/.matterforge — ` : "Stored in this browser's IndexedDB per project — ",
                h("b", null, "export a backup"),
                `: ${serverMode ? "without it," : "clearing site data must never lock"} your devices ${serverMode ? "take no more updates" : "out of OTA"}. Backups also import into the CLI (signing_key_hex is the .matterforge/signing.key format).`,
            ),
            !name ? h("div", { class: "diag" }, "Fix device.ts first: keys are per device name.") : null,
            key
                ? h(
                      "dl",
                      { class: "kv" },
                      h("dt", null, "public key"),
                      h("dd", { class: "mono" }, toHex(key.publicKey), " ", h("button", { class: "btn small ghost", onclick: () => copyText(toHex(key.publicKey)) }, "copy")),
                      h("dt", null, "created"),
                      h("dd", null, new Date(key.createdAt).toLocaleString()),
                      h("dt", null, "last bundle_seq"),
                      h("dd", { class: "mono" }, String(key.lastBundleSeq || "—")),
                  )
                : name
                  ? h("div", { class: "diag" }, "No key yet: one is generated on the first build, or import a backup.")
                  : null,
            h(
                "div",
                { class: "flash-actions" },
                h("button", { class: "btn", disabled: !key, onclick: exportBackup }, "Export JSON"),
                h("button", { class: "btn", disabled: !name, onclick: importBackup }, "Import JSON / signing.key"),
                h("button", { class: "btn ghost", disabled: !name, onclick: () => void regenerate() }, key ? "Generate new key…" : "Generate key"),
            ),
        ),
    );
}

async function refreshKey() {
    const name = keyName();
    if (name && state.key?.project !== name) {
        state.key = await loadProjectKey(name).catch(() => undefined);
        renderKeysTab();
        renderFlashTab();
    }
}

/* ---------------------------------------------------------------------------------------------------------------- */
/* boot                                                                                                              */

function populateSelects() {
    const template = $("#template") as HTMLSelectElement;
    template.replaceChildren(...TEMPLATES.map(t => h("option", { value: t.id, title: t.description }, t.title)));
    template.value = state.templateId;
    template.onchange = () => {
        loadTemplate(template.value);
        const t = TEMPLATES.find(x => x.id === template.value)!;
        setTarget(t.target);
    };
    const target = $("#target") as HTMLSelectElement;
    target.replaceChildren(...TARGETS.map(t => h("option", { value: t.id, title: t.detail }, t.label)));
    target.value = state.target;
    target.onchange = () => setTarget(target.value as TargetId);
}

function setTarget(id: TargetId, save = true) {
    state.target = id;
    if (!serverMode) {
        store.set("target", id);
    } else if (save && project) {
        void projects.setTarget(project.name, id).catch(err => sconsole.note(`the target is not saved: ${errorMessage(err)}`, "error"));
    }
    ($("#target") as HTMLSelectElement).value = id;
    state.sdkStatus = "";
    wasm?.warmUp(id);
    renderTopologyTab();
    renderHeader();
}

for (const btn of document.querySelectorAll<HTMLButtonElement>("#tabs button")) {
    btn.onclick = () => selectTab(btn.dataset.tab!);
}
$("#build").onclick = () => void startBuild();
$("#reset-template").onclick = () => {
    if (confirm("Discard your edits and reload the template?")) {
        loadTemplate(state.templateId, true);
    }
};
$("#console-connect").onclick = () => void connectConsole();
$("#console-reset").onclick = () => void link.resetToApp().catch(err => sconsole.note(errorMessage(err), "error"));
$("#console-clear").onclick = () => sconsole.clear();
if (!support.webSerial) {
    ($("#console-connect") as HTMLButtonElement).disabled = true;
    ($("#console-reset") as HTMLButtonElement).disabled = true;
    $("#serial-state").textContent = webSerialHint(support) ?? "";
}

populateSelects();
if (homeAssistant) {
    $("#ha-menu").hidden = false;
    $("#ha-menu").onclick = () => homeAssistant.toggleMenu();
}
if (serverMode) {
    for (const id of ["#template-field", "#reset-template"]) {
        $(id).hidden = true;
    }
    $("#back").hidden = false;
    $("#back").onclick = () => showHome();
    window.addEventListener("beforeunload", () => void project?.flush().catch(() => undefined));
    const name = /^#\/([\w.-]+)$/.exec(location.hash)?.[1];
    showHome();
    if (name) {
        await openProject(name);
    }
} else {
    loadTemplate(state.templateId);
    setTarget(state.target);
    renderBuildTab();
    renderFlashTab();
    renderKeysTab();
}
void ed25519Supported().then(ok => {
    if (!ok && !serverMode) {
        sconsole.note("This browser's WebCrypto has no Ed25519: signing keys cannot be generated here (Chrome 137+, Firefox 129+, Safari 17+).", "error");
    }
});
