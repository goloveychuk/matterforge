/** Progress and result of a build. */

import { builtFile, STEP_TITLES, type BuiltFile, type StepId } from "../build/builder.ts";
import { onServer } from "../app/session.ts";
import { build, canBuild, ensureBuilt, workspace, type Build, type Built } from "../app/workspace.ts";
import { useStore } from "../app/store.ts";
import { notifyError, openTab } from "../app/ui.ts";
import { CLUSTERS } from "../../../sdk/src/clusters.ts";
import { download, formatBytes } from "../util/format.ts";
import { Badge, Button, Details, IconButton, Notice, Progress } from "./parts.tsx";

const STEPS: readonly StepId[] = ["runtime", "bytecode", "logic", "sdk", "link", "image"];
const MARK = { pending: "○", running: "◌", done: "✓", failed: "✗" };

/** Starts it and shows how it goes. */
export function startBuild(debug: boolean) {
    openTab("install");
    void build(debug);
}

/** Both flavours, wherever they are shown. */
export function BuildButtons({ className = "" }: { className?: string }) {
    const running = useStore(workspace, s => s.build?.running);
    const debug = useStore(workspace, s => s.build?.debug);
    const ready = useStore(workspace, canBuild);
    return (
        <div className={`build-buttons ${className}`}>
            <Button kind="debug" icon="bug" disabled={running || !ready} title="The same firmware with verbose logs, about 50 KB larger" onClick={() => startBuild(true)}>
                {running && debug ? "Building…" : "Build debug"}
            </Button>
            <Button kind="primary" icon="build" disabled={running || !ready} title="Ctrl/⌘ + Enter" onClick={() => startBuild(false)}>
                {running && !debug ? "Building…" : "Build"}
            </Button>
        </div>
    );
}

export function BuildProgress({ build: { steps, debug } }: { build: Build }) {
    const now = steps.find(s => s.status === "running");
    const finished = steps.filter(s => s.status === "done").length;
    return (
        <div className="build-progress">
            <div role="status">
                {now ? STEP_TITLES[now.step] : steps.length ? "Working" : "Starting"}
                {debug && <Badge kind="debug">debug</Badge>}
            </div>
            <Progress label="Build" value={Math.min(1, (finished + (now?.progress ?? 0)) / STEPS.length)} />
            {now?.progress !== undefined && now.detail && <div className="dim small">{now.detail}</div>}
        </div>
    );
}

function Steps({ build: { steps, log } }: { build: Build }) {
    const shown = [...STEPS, ...steps.map(s => s.step).filter(id => !STEPS.includes(id))];
    return (
        <>
            <ol className="steps">
                {shown.map(id => {
                    const step = steps.find(s => s.step === id);
                    const status = step?.status ?? "pending";
                    return (
                        <li key={id} className={status}>
                            <span aria-label={status}>{MARK[status]}</span>
                            <div>
                                {STEP_TITLES[id]}
                                {step?.detail && <div className="dim small mono">{step.detail}</div>}
                            </div>
                            {step?.ms !== undefined && <span className="dim small mono">{step.ms.toFixed(0)} ms</span>}
                        </li>
                    );
                })}
            </ol>
            {log.length > 0 && <pre className="output">{log.join("\n")}</pre>}
        </>
    );
}

function Meter({ label, used, capacity }: { label: string; used: number; capacity: number }) {
    const share = used / capacity;
    return (
        <div className="meter">
            <span>{label}</span>
            <span className="mono small">
                {formatBytes(used)} of {formatBytes(capacity)}
            </span>
            <div className={share > 0.95 ? "bad" : share > 0.85 ? "warn" : ""}>
                <div style={{ width: `${Math.min(100, share * 100)}%` }} />
            </div>
        </div>
    );
}

function Facts({ built: { report } }: { built: Built }) {
    const facts: [string, string][] = [
        ["SDK", `${report.sdk}, ESP-IDF ${report.idfVersion}, esp_matter ${report.espMatterVersion}`],
        ["Matter clusters", `${report.clusters.length} of ${Object.keys(CLUSTERS).length} linked`],
        ["Flash", `${formatBytes(report.flashCode)} code, ${formatBytes(report.flashData)} constants`],
        ["RAM", `${formatBytes(report.ramData)} data, ${formatBytes(report.ramBss)} zeroed`],
        ["Bytecode", formatBytes(report.bytecodeBytes)],
    ];
    return (
        <dl className="facts">
            {facts.map(([name, value]) => (
                <div key={name}>
                    <dt>{name}</dt>
                    <dd>{value}</dd>
                </div>
            ))}
        </dl>
    );
}

const save = (name: string, file: BuiltFile) => void file.data().then(data => download(name, data), notifyError);

function Files({ built }: { built: Built }) {
    const files = [...built.files].sort((a, b) => (a.offset ?? 1e9) - (b.offset ?? 1e9));
    return (
        <ul className="files">
            {files.map(file => (
                <li key={file.name}>
                    <div className="grow">
                        <span className="mono">{file.name}</span>
                        <div className="dim small mono">
                            {formatBytes(file.bytes)}
                            {file.offset !== undefined && ` at 0x${file.offset.toString(16).toUpperCase()}`}
                        </div>
                    </div>
                    <IconButton icon="install" label={`Download ${file.name}`} onClick={() => save(file.name, file)} />
                </li>
            ))}
        </ul>
    );
}

function describeBuilt(built: Built, stale: boolean): string {
    if (!built.from) {
        return "built before this page was opened";
    }
    return stale ? "device.ts or its settings changed since this build" : `built in ${(built.totalMs / 1000).toFixed(1)} s, for ${built.target.label.replace(" (debug logs)", "")}`;
}

export function BuildCard() {
    const now = useStore(workspace, s => s.build);
    const built = useStore(workspace, s => s.built);
    const stale = useStore(workspace, s => s.stale);
    const bytes = useStore(workspace, s => s.download);
    const errors = useStore(workspace, s => s.diagnostics);
    return (
        <div className="card">
            {now?.running ? (
                <BuildProgress build={now} />
            ) : (
                <>
                    {now?.error && (
                        <Notice level="error">
                            <pre>{now.error}</pre>
                        </Notice>
                    )}
                    {!onServer && errors.length > 0 && !now?.error && <Notice level="error">{errors[0].message}</Notice>}
                    {built ? (
                        <div className="build-result">
                            <b className="figure">{formatBytes(built.report.firmwareBytes)}</b>
                            {built.target.debug && <Badge kind="debug">debug</Badge>}
                            <span className="dim">{describeBuilt(built, stale)}</span>
                        </div>
                    ) : (
                        !now?.error && <p className="dim">Not built yet. {onServer ? "The server builds it, and goes on if you close this page" : "It runs in this browser"}{bytes ? `, and the first build downloads ${formatBytes(bytes)}` : ""}.</p>
                    )}
                </>
            )}
            {built && !now?.running && (
                <>
                    <Meter label="Firmware slot" used={built.report.firmwareBytes} capacity={built.report.otaSlotBytes} />
                    <Meter label="Logic slot" used={built.report.logicBytes} capacity={built.report.logicSlotBytes} />
                </>
            )}
            <BuildButtons className="phone-only" />
            {now && now.steps.length > 0 && (
                <Details title="Steps">
                    <Steps build={now} />
                </Details>
            )}
            {built && !now?.running && (
                <Details title="Size and files">
                    <Facts built={built} />
                    <Files built={built} />
                </Details>
            )}
        </div>
    );
}

/** The file for the Matter server of Home Assistant. */
export async function downloadUpdate() {
    const built = await ensureBuilt();
    const update = builtFile(built, "update.ota");
    if (built && update) {
        save(`${built.name}-update.ota`, update);
    }
}
