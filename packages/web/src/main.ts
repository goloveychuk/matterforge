import type { DeviceBuildIR } from "@matterforge/sdk";
import { DslEvaluator } from "./dsl/client.ts";
import type { Diagnostic } from "./dsl/evaluate.ts";
import { FabricClient, tokenFromHash, type FabricNode } from "./ota/fabric.ts";
import { homeAssistantHost } from "./ota/host.ts";
import { deviceStatus, LAN_PUSH_HINT, lanPushAvailable, pushOta, requireFirmwareFeatures } from "./ota/lan-push.ts";
import { OpenProject, ProjectsClient } from "./projects.ts";
import { detectSupport, webSerialHint } from "./serial/compat.ts";
import { flashImages, FULL_FLASH_LAYOUT, nvsEraseImage, type FlashImage } from "./serial/flasher.ts";
import { SerialLink } from "./serial/link.ts";
import {
    ed25519Supported,
    exportKey,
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
import { chipLabel, FLASH, TARGETS, targetById, type TargetId } from "./targets.ts";
import { TEMPLATES } from "./templates/index.ts";
import { renderReport, renderSteps, type StepState } from "./ui/build-panel.ts";
import { SerialConsole } from "./ui/console.ts";
import { DevicesTab } from "./ui/devices.ts";
import { $, clear, h } from "./ui/dom.ts";
import { Home } from "./ui/home.ts";
import { MfWasm } from "./wasm/mf-wasm.ts";
import { createEditor } from "./ui/editor.ts";
import { renderTopology } from "./ui/topology.ts";
import { copyText } from "./util/clipboard.ts";
import { download, errorMessage, formatBytes, toHex } from "./util/format.ts";
import type { BuildArtifacts, BuildReport, StepId, WorkerMessage, WorkerRequest } from "./worker/protocol.ts";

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
    buildId: 0,
    steps: new Map<StepId, StepState>(),
    log: [] as { level: string; text: string }[],
    report: undefined as BuildReport | undefined,
    artifacts: undefined as BuildArtifacts | undefined,
    builtFor: undefined as string | undefined,
    /** What the built fctry.bin was made from. */
    fctry: undefined as { publicKey: Uint8Array; passcode: number; discriminator: number; name: string } | undefined,
    /** Target of the in-flight build / of the artifacts in `artifacts` (the flash chip check uses it). */
    buildTarget: undefined as TargetId | undefined,
    builtTarget: undefined as TargetId | undefined,
    error: undefined as string | undefined,
    flash: { busy: false, progress: 0, status: "" },
    productId: store.get("productId") ?? "",
    lanHost: store.get("lanHost") ?? "",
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
/* server: Home Assistant, or `matterforge serve`; the public site has none                                          */

const linkToken = tokenFromHash(location.hash);
if (linkToken) {
    store.set("serverToken", linkToken);
    history.replaceState(null, "", location.pathname + location.search); // not into bookmarks and screenshots
}
const homeAssistant = homeAssistantHost();
const serverToken = store.get("serverToken") ?? "";
const fabric = new FabricClient(homeAssistant?.send ?? serverToken);
const projects = new ProjectsClient(fabric);
/** With a server that keeps projects, the editor has their files instead of templates. */
const withProjects = !!homeAssistant || (!!serverToken && (await projects.list().then(() => true, () => false)));
let project: OpenProject | undefined;
/** The project has no target yet: the board and radio in its source decide. */
let chooseTarget = false;
/** A device that gets the running build. */
let sendTo: { build: number; node: number } | undefined;
/** What the signing key is kept under. */
const keyName = () => project?.name ?? state.ir?.name;
if (withProjects) {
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
        if (withProjects) {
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
/* build worker                                                                                                      */

const worker = new Worker(new URL("./worker/build.worker.ts", import.meta.url), { type: "module", name: "matterforge-build" });
const send = (req: WorkerRequest) => worker.postMessage(req);

worker.onmessage = (ev: MessageEvent<WorkerMessage>) => {
    const msg = ev.data;
    if (msg.type === "sdk") {
        if (msg.target === state.target) {
            state.sdkStatus =
                msg.state === "missing" && msg.bytes === undefined
                    ? `SDK ${msg.target} not packaged`
                    : `SDK ${msg.target} ${msg.state === "cached" ? "cached" : msg.state}${msg.bytes ? ` (${formatBytes(msg.bytes)})` : ""}`;
            renderHeader();
        }
        return;
    }
    if (msg.id !== state.buildId) {
        return;
    }
    if (msg.type === "step") {
        state.steps.set(msg.step, { status: msg.status, detail: msg.detail, ms: msg.ms, progress: msg.progress });
    } else if (msg.type === "log") {
        state.log.push({ level: msg.level, text: msg.text });
    } else if (msg.type === "done") {
        state.building = false;
        state.error = msg.ok ? undefined : msg.error;
        state.report = msg.report;
        state.artifacts = msg.artifacts;
        if (msg.ok) {
            state.builtFor = state.ir?.name;
            state.builtTarget = state.buildTarget;
            const r = msg.report!;
            sconsole.note(
                `build ok: firmware.bin ${r.firmwareBytes !== undefined ? formatBytes(r.firmwareBytes) : "—"}` +
                    `${r.headroomBytes !== undefined ? ` (${formatBytes(r.headroomBytes)} headroom)` : ""}, link ${r.linkMs?.toFixed(0) ?? "—"} ms, total ${(r.totalMs / 1000).toFixed(2)} s`,
            );
        }
        if (sendTo?.build === msg.id && msg.ok) {
            showHome();
            devices.send(sendTo.node);
        }
        sendTo = undefined;
        renderFlashTab();
        renderHeader();
    }
    renderBuildTab();
};
worker.onerror = ev => {
    state.building = false;
    state.error = `build worker crashed: ${ev.message}`;
    renderBuildTab();
    renderHeader();
};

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
    if (state.building) {
        return;
    }
    if (!state.ir) {
        selectTab("topology");
        return;
    }
    selectTab("build");
    state.building = true;
    state.error = undefined;
    state.report = undefined;
    state.artifacts = undefined;
    state.log = [];
    state.steps = new Map();
    state.buildId++;
    state.buildTarget = state.target;
    renderBuildTab();
    renderHeader();
    try {
        const key = await ensureKey();
        const bundleSeq = await nextBundleSeq(key);
        state.fctry = { publicKey: key.publicKey, passcode: key.passcode, discriminator: key.discriminator, name: state.ir.displayName };
        const productId = state.productId ? parseInt(state.productId, 16) : undefined;
        send({
            type: "build",
            id: state.buildId,
            ir: state.ir,
            target: state.target,
            signingSeed: key.seed,
            publicKey: key.publicKey,
            bundleSeq,
            productId: Number.isFinite(productId) ? productId : undefined,
            vendorId: MATTER_TEST_VENDOR_ID,
            passcode: key.passcode,
            discriminator: key.discriminator,
        });
    } catch (err) {
        state.building = false;
        state.error = errorMessage(err);
        renderBuildTab();
        renderHeader();
    }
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

function artifact(name: string): Uint8Array | undefined {
    return state.artifacts?.files[name]?.data;
}

async function flash(kind: "full" | "logic" | "reset") {
    if (state.flash.busy) {
        return;
    }
    const images: FlashImage[] = [];
    if (kind === "reset") {
        images.push(nvsEraseImage());
    } else if (kind === "full") {
        if (state.factoryReset) {
            images.push(nvsEraseImage());
        }
        for (const entry of FULL_FLASH_LAYOUT) {
            const data = artifact(entry.name);
            if (data) {
                images.push({ name: entry.name, address: entry.address, data });
            } else if (entry.required) {
                sconsole.note(`full flash needs ${entry.name}: build first`, "error");
                return;
            } else {
                sconsole.note(`${entry.name} not built (mf-wasm missing): flashing without it`, "warn");
            }
        }
    } else {
        const logic = artifact("logic.lbc");
        if (!logic) {
            sconsole.note("no logic.lbc: build with mf-wasm integrated first", "error");
            return;
        }
        images.push({ name: "logic.lbc", address: FLASH.logicA, data: logic });
    }
    let joins = false;
    /** Only the board gets the private key: it is not in the fctry.bin of the build. */
    const withMembership = async (mac: string): Promise<FlashImage[]> => {
        const { fctry } = state;
        const productId = state.report?.productId;
        if (kind !== "full" || !fctry || productId === undefined || !images.some(image => image.name === "fctry.bin")) {
            return images;
        }
        const membership = await devices.provision(mac, fctry.name);
        const { mf } = membership ? await MfWasm.load() : {};
        if (!membership || !mf) {
            return images;
        }
        const data = mf.generateFctry(fctry.publicKey, productId, fctry.passcode, fctry.discriminator, fctry.name, membership);
        joins = true;
        return images.map(image => (image.name === "fctry.bin" ? { ...image, data } : image));
    };
    try {
        if (!link.port) {
            await link.choose();
        }
        state.flash = { busy: true, progress: 0, status: "connecting to the ROM bootloader…" };
        renderFlashTab();
        const result = await link.exclusive(port =>
            flashImages(
                port,
                withMembership,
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
        if (joins) {
            sconsole.note(`pair "${state.fctry?.name}" with Home Assistant or Apple Home: it then also joins the MatterForge fabric by itself`);
        }
    } catch (err) {
        state.flash = { busy: false, progress: 0, status: `flash failed: ${errorMessage(err)}` };
        sconsole.note(state.flash.status, "error");
    }
    renderFlashTab();
}

/* ---------------------------------------------------------------------------------------------------------------- */
/* devices on Matter                                                                                                 */

const home = withProjects
    ? new Home($("#home-projects"), projects, {
          open: name => void openProject(name),
          changed: () => devices.render(),
          note: homeNote,
      })
    : undefined;
const devices = new DevicesTab($(home ? "#home-devices" : "#tab-devices"), {
    client: fabric,
    connected: !!homeAssistant || !!serverToken,
    payload: kind => (kind === "logic" ? artifact("logic.lbc") : (artifact("update.mfot") ?? artifact("update.mffw"))),
    built: () => ({ name: state.builtFor, features: state.report?.requiredFeatures ?? [] }),
    note: (text, level) => (home ? homeNote(text, level) : sconsole.note(text, level)),
    actions: home ? (node, idle) => deviceActions(home, node, idle) : undefined,
    provisioned: async node => {
        if (project) {
            await projects.link(project.name, node);
        }
    },
});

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
        h("button", { class: "btn small primary", disabled: !idle || state.building, title: "Builds it and sends the update", onclick: () => void updateDeviceOf(runs.name, node.id) }, "Update"),
        h("button", { class: "btn small", onclick: () => void openProject(runs.name) }, `Edit ${runs.name}`),
    ];
}

/* ---------------------------------------------------------------------------------------------------------------- */
/* projects                                                                                                          */

function showHome() {
    document.body.dataset.view = "home";
    history.replaceState(null, "", "#");
    devices.setVisible(true);
    void home?.refresh();
}

function showEditor(name: string) {
    document.body.dataset.view = "ide";
    history.replaceState(null, "", `#/${name}`);
    devices.setVisible(false);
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
    Object.assign(state, { ir: undefined, key: undefined, artifacts: undefined, report: undefined, builtFor: undefined, fctry: undefined, error: undefined, log: [] });
    state.steps = new Map();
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
    return true;
}

async function updateDeviceOf(name: string, node: number) {
    if (!(await openProject(name))) {
        return;
    }
    await runEval();
    if (state.ir && !state.building) {
        sendTo = { build: state.buildId + 1, node };
        await startBuild();
    }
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
    devices.setVisible(tab === "devices");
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
    } else if (state.report?.firmwareBytes) {
        chips.push(h("span", { class: "badge ok" }, `firmware.bin ${formatBytes(state.report.firmwareBytes)}`));
    }
    if (state.sdkStatus) {
        chips.push(h("span", { class: "badge" }, state.sdkStatus));
    }
    clear(status, chips);
    ($("#build") as HTMLButtonElement).disabled = state.building || !state.ir;
}

function renderTopologyTab() {
    clear(
        $("#tab-topology"),
        renderTopology({ ir: state.ir, diagnostics: state.diagnostics, warnings: state.warnings, evalMs: state.evalMs, target: targetById(state.target) }),
    );
}

function renderBuildTab() {
    const report = state.report;
    const mf = report?.mfWasm;
    clear(
        $("#tab-build"),
        h(
            "div",
            { class: "build" },
            h(
                "div",
                { class: "build-head" },
                h("div", null, h("h2", null, state.ir ? `${state.ir.displayName} → ${state.target}` : "Build"), h("div", { class: "dim small" }, "Everything runs in this tab: no server, no toolchain install.")),
                h("button", { class: "btn primary", disabled: state.building || !state.ir, onclick: () => void startBuild() }, state.building ? "Building…" : "Build"),
            ),
            state.error ? h("pre", { class: "diag errors" }, state.error) : null,
            mf && !mf.available ? h("div", { class: "diag warnings" }, h("b", null, "mf-wasm not integrated. "), mf.reason ?? "") : null,
            state.steps.size || state.building ? renderSteps(state.steps) : h("div", { class: "empty" }, "Press Build (Ctrl/⌘+Enter) to run the in-browser toolchain."),
            report && state.artifacts ? renderReport(report, state.artifacts) : null,
            state.log.length ? h("details", { class: "log" }, h("summary", null, `log (${state.log.length})`), h("pre", null, state.log.map(l => l.text).join("\n"))) : null,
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
    const built = !!state.artifacts;
    const stale = built && state.builtFor !== state.ir?.name;
    const canLan = lanPushAvailable(support);
    const busy = state.flash.busy;
    const logicOta = artifact("logic.ota");
    const updateOta = artifact("update.ota");
    const logic = artifact("logic.lbc");
    const combo = artifact("update.mfot") ?? artifact("update.mffw");
    const requiredFeatures = state.report?.requiredFeatures ?? [];

    const lan = async (what: "logic" | "update" | "status") => {
        const host = (document.querySelector<HTMLInputElement>("#lan-host")?.value ?? "").trim();
        if (!host) {
            sconsole.note("enter the device's IP address or mDNS name", "warn");
            return;
        }
        state.lanHost = host;
        store.set("lanHost", host);
        try {
            if (what === "status") {
                sconsole.note(`GET ${host}/api/status → ${JSON.stringify(await deviceStatus(host, support))}`);
                return;
            }
            const payload = what === "logic" ? logic : combo;
            if (!payload) {
                sconsole.note(`nothing to push: build ${what === "logic" ? "logic.lbc" : "update.mfot"} first`, "error");
                return;
            }
            if (what === "logic") {
                await requireFirmwareFeatures(host, requiredFeatures, support);
            }
            sconsole.note(`POST ${host}/api/ota (${formatBytes(payload.length)})…`);
            sconsole.note(`device: ${JSON.stringify(await pushOta(host, payload, support))}`);
        } catch (err) {
            sconsole.note(`LAN push failed: ${errorMessage(err)}`, "error");
        }
    };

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
                h("button", { class: "btn", disabled: !support.webSerial || !logic || busy, onclick: () => void flash("logic") }, "Flash logic only"),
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
                "Logic only rewrites the 64 KiB logic_a slot (< 1 s) and leaves firmware.bin alone. ",
                "A device that is still paired to a controller does not advertise over BLE: factory reset it before pairing again.",
            ),
            logic && requiredFeatures.length
                ? h(
                      "div",
                      { class: "diag warnings" },
                      `"Flash logic only" and logic.ota need a device that already runs firmware with ${requiredFeatures.join(" and ")}. For others use "Full flash" or update.ota.`,
                  )
                : null,
            h("progress", { id: "flash-progress", max: 1, value: state.flash.progress, class: busy ? "active" : "" }),
            h("div", { id: "flash-status", class: "small mono" }, state.flash.status),

            h("h2", null, "Matter OTA files"),
            h(
                "div",
                { class: "flash-actions" },
                h("button", { class: "btn", disabled: !logicOta, onclick: () => logicOta && download(`${state.ir?.name ?? "device"}-logic.ota`, logicOta) }, "Download logic.ota"),
                h("button", { class: "btn", disabled: !updateOta, onclick: () => updateOta && download(`${state.ir?.name ?? "device"}-update.ota`, updateOta) }, "Download update.ota"),
            ),
            h(
                "div",
                { class: "dim small" },
                "CSA Matter OTA images (0x1BEEF11E) for Home Assistant's Matter Server dashboard or any OTA provider — works for Thread devices. ",
                "logic.ota carries just the signed logic bundle; update.ota the MFOT envelope (firmware.bin + logic.lbc).",
            ),
            h(
                "label",
                { class: "field" },
                "Product ID (hex) ",
                h("input", {
                    value: state.productId,
                    placeholder: state.report?.productId !== undefined ? state.report.productId.toString(16) : "auto from name",
                    size: 8,
                    oninput: (ev: Event) => {
                        state.productId = (ev.target as HTMLInputElement).value.trim();
                        store.set("productId", state.productId);
                    },
                }),
                h("span", { class: "dim small" }, ` vendor 0x${MATTER_TEST_VENDOR_ID.toString(16).toUpperCase()} (CSA test VID)`),
            ),

            h("h2", null, "LAN push (Wi-Fi devices)"),
            canLan
                ? h(
                      "div",
                      null,
                      h(
                          "div",
                          { class: "row" },
                          h("input", { id: "lan-host", value: state.lanHost, placeholder: "192.168.1.42 or living-room.local", size: 26 }),
                          h("button", { class: "btn small", onclick: () => void lan("status") }, "Status"),
                          h("button", { class: "btn small", disabled: !logic, onclick: () => void lan("logic") }, "Push logic"),
                          h("button", { class: "btn small", disabled: !combo, onclick: () => void lan("update") }, "Push firmware + logic"),
                      ),
                      h(
                          "div",
                          { class: "dim small" },
                          support.localNetworkAccess
                              ? "Chrome Local Network Access: the first push asks for permission to reach devices on your network."
                              : "Served from localhost: plain CORS fetch to the device.",
                      ),
                  )
                : h("div", { class: "diag" }, LAN_PUSH_HINT),
        ),
    );
}

function renderKeysTab() {
    const key = state.key;
    const name = state.ir && keyName();
    const exportBackup = () => {
        if (key) {
            download(`${key.project}.matterforge-key.json`, JSON.stringify(exportKey(key), null, 2), "application/json");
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
                withProjects ? `Kept on the server, in ${name ?? "the folder"}/.matterforge — ` : "Stored in this browser's IndexedDB per project — ",
                h("b", null, "export a backup"),
                `: ${withProjects ? "without it," : "clearing site data must never lock"} your devices ${withProjects ? "take no more updates" : "out of OTA"}. Backups also import into the CLI (signing_key_hex is the .matterforge/signing.key format).`,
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
    if (!withProjects) {
        store.set("target", id);
    } else if (save && project) {
        void projects.setTarget(project.name, id).catch(err => sconsole.note(`the target is not saved: ${errorMessage(err)}`, "error"));
    }
    ($("#target") as HTMLSelectElement).value = id;
    state.sdkStatus = "";
    send({ type: "warmup", target: id });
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
if (withProjects) {
    for (const id of ["#template-field", "#reset-template", "#devices-tab"]) {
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
    if (linkToken) {
        selectTab("devices");
    }
}
void ed25519Supported().then(ok => {
    if (!ok && !withProjects) {
        sconsole.note("This browser's WebCrypto has no Ed25519: signing keys cannot be generated here (Chrome 137+, Firefox 129+, Safari 17+).", "error");
    }
});
