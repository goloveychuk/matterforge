/** One open device. On a phone its five parts are tabs; in a wide window the code and the logs stay, next to one of the others. */

import { useEffect, useRef, useState, type KeyboardEvent, type PointerEvent } from "react";
import { flushSync } from "react-dom";
import { library, refreshLibrary } from "../app/library.ts";
import { restartBoard, serial, toggleConsole } from "../app/serial.ts";
import { settings, support } from "../app/session.ts";
import { useStore } from "../app/store.ts";
import { openList, openTab, sconsole, TABS, ui, type Tab } from "../app/ui.ts";
import { editor, workspace } from "../app/workspace.ts";
import { findBoard } from "../device-config.ts";
import { webSerialHint } from "../serial/compat.ts";
import { describeConfig } from "./board-fields.tsx";
import { BuildButtons } from "./build.tsx";
import { Install } from "./install.tsx";
import { Overview } from "./overview.tsx";
import { Button, CopyButton, Foreign, Icon, IconButton, Menu, type IconName } from "./parts.tsx";
import { Settings } from "./settings.tsx";

const LABELS: Record<Tab, { label: string; icon: IconName }> = {
    code: { label: "Code", icon: "code" },
    device: { label: "Device", icon: "device" },
    install: { label: "Install", icon: "install" },
    logs: { label: "Logs", icon: "logs" },
    settings: { label: "Settings", icon: "settings" },
};

/** The errors in the code, in words: a phone has no pointer to hover over the underlined text with. */
function Problems() {
    const diagnostics = useStore(workspace, s => s.diagnostics);
    const [all, setAll] = useState(false);
    if (!diagnostics.length) {
        return null;
    }
    return (
        <div className="problems" role="status">
            {(all ? diagnostics : diagnostics.slice(0, 1)).map((d, i) => (
                <button key={i} type="button" disabled={!d.line} onClick={() => d.line && editor.goTo(d.line, d.column)}>
                    {d.line && <span className="mono">Line {d.line}</span>} {d.message}
                </button>
            ))}
            {diagnostics.length > 1 && (
                <button type="button" className="more" onClick={() => setAll(!all)}>
                    {all ? "Show the first" : `${diagnostics.length - 1} more`}
                </button>
            )}
        </div>
    );
}

function Code() {
    return (
        <div className="pane code" data-pane="code">
            <Foreign element={editor.view.dom} className="editor" onMount={() => editor.view.requestMeasure()} />
            <Problems />
        </div>
    );
}

function showBoard() {
    // Now, so that the editor is on the screen, and while the tap still counts for the keyboard of a phone
    flushSync(() => openTab("code"));
    const at = findBoard(editor.getSource());
    if (at) {
        editor.goTo(at.line, at.column);
    }
}

const MIN_LOGS = 80;
const clampLogs = (px: number) => Math.round(Math.min(Math.max(px, MIN_LOGS), Math.max(MIN_LOGS, innerHeight - 220)));

/** The upper edge of the logs in a wide window. */
function Resizer({ height, onChange }: { height: number | undefined; onChange(height: number | undefined, done: boolean): void }) {
    const from = useRef<{ y: number; height: number }>(undefined);
    const current = (el: HTMLElement) => el.parentElement!.getBoundingClientRect().height;
    const move = (ev: PointerEvent<HTMLDivElement>, done: boolean) => {
        if (from.current) {
            onChange(clampLogs(from.current.height + from.current.y - ev.clientY), done);
        }
        if (done) {
            from.current = undefined;
        }
    };
    const onKeyDown = (ev: KeyboardEvent<HTMLDivElement>) => {
        const step = { ArrowUp: 1, ArrowDown: -1 }[ev.key];
        if (step) {
            ev.preventDefault();
            onChange(clampLogs(current(ev.currentTarget) + step * (ev.shiftKey ? 80 : 20)), true);
        }
    };
    return (
        <div
            className="resizer"
            role="separator"
            aria-orientation="horizontal"
            aria-label="Height of the logs"
            aria-valuenow={height}
            tabIndex={0}
            title="Drag to resize, double-click to reset"
            onPointerDown={ev => {
                ev.preventDefault();
                ev.currentTarget.setPointerCapture(ev.pointerId);
                from.current = { y: ev.clientY, height: current(ev.currentTarget) };
            }}
            onPointerMove={ev => move(ev, false)}
            onPointerUp={ev => move(ev, true)}
            onPointerCancel={ev => move(ev, true)}
            onDoubleClick={() => onChange(undefined, true)}
            onKeyDown={onKeyDown}
        />
    );
}

function Logs({ visible }: { visible: boolean }) {
    const { state, detail, hasPort, onboarding } = useStore(serial, s => s);
    const [height, setHeight] = useState(() => Number(settings.get("consoleHeight")) || undefined);
    const hint = webSerialHint(support);
    useEffect(() => sconsole.shown(), [visible, height]);
    return (
        <div className="pane logs" data-pane="logs" style={{ "--logs-height": height && `${height}px` } as React.CSSProperties}>
            <Resizer
                height={height}
                onChange={(next, done) => {
                    setHeight(next);
                    if (done) {
                        settings.set("consoleHeight", String(next ?? ""));
                    }
                }}
            />
            <header>
                <span className="grow dim small">{hint ?? (state === "disconnected" ? detail || "No board is connected over USB" : detail)}</span>
                {!hint && (
                    <Button disabled={state === "busy"} onClick={() => void toggleConsole()}>
                        {state === "monitoring" ? "Disconnect" : "Connect"}
                    </Button>
                )}
                <Menu
                    label="More for the logs"
                    items={[
                        !hint && { label: "Restart board", disabled: !hasPort || state === "busy", run: () => void restartBoard() },
                        { label: "Clear", run: () => sconsole.clear() },
                    ]}
                />
            </header>
            {(onboarding.qr || onboarding.manual) && (
                <div className="onboarding">
                    <span>Pairing code of this board</span>
                    <b className="mono">{onboarding.manual ?? onboarding.qr}</b>
                    <CopyButton text={onboarding.manual ?? onboarding.qr ?? ""} label="Copy the pairing code" />
                    {onboarding.qr && (
                        <a href={`https://project-chip.github.io/connectedhomeip/qrcode.html?data=${encodeURIComponent(onboarding.qr)}`} target="_blank" rel="noopener">
                            QR code
                        </a>
                    )}
                </div>
            )}
            <Foreign element={sconsole.element} className="console" onMount={() => sconsole.shown()} />
        </div>
    );
}

export function Device({ name }: { name: string }) {
    const tab = useStore(ui, s => s.route.tab);
    const side = useStore(ui, s => s.side);
    const open = useStore(workspace, s => s.project === name);
    const config = useStore(workspace, s => s.config);
    const save = useStore(workspace, s => s.save);
    const building = useStore(workspace, s => s.build?.running);
    const errors = useStore(workspace, s => s.diagnostics.length);
    useEffect(() => {
        if (!library.get().list) {
            void refreshLibrary();
        }
    }, []);
    if (!open) {
        return (
            <>
                <header className="bar">
                    <IconButton icon="back" label="All devices" onClick={openList} />
                    <h1>{name}</h1>
                </header>
                <p className="opening dim">Opening…</p>
            </>
        );
    }
    const mark = (t: Tab) => (t === "code" && errors ? "bad" : t === "install" && building ? "busy" : undefined);
    const tabs = (shown: readonly Tab[], current: Tab, className: string) => (
        <nav className={className} aria-label="Parts of the device">
            {shown.map(t => (
                <button key={t} type="button" aria-current={t === current ? "page" : undefined} onClick={() => openTab(t)}>
                    <Icon name={LABELS[t].icon} />
                    <span>{LABELS[t].label}</span>
                    {mark(t) && <i className={`lamp ${mark(t)}`} />}
                </button>
            ))}
        </nav>
    );
    return (
        <div className="device" data-tab={tab}>
            <header className="bar">
                <IconButton icon="back" label="All devices" onClick={openList} />
                <div className="grow title">
                    <h1>{config.name ?? name}</h1>
                    <div className="dim small">
                        {config.board && (
                            <button type="button" className="link" title="Show board and radio in device.ts" onClick={showBoard}>
                                {describeConfig(config)}
                            </button>
                        )}
                        <span role="status" className={save.bad ? "bad-text" : ""}>
                            {save.text}
                        </span>
                    </div>
                </div>
                <BuildButtons className="wide-only" />
            </header>
            <Code />
            <Logs visible={tab === "logs"} />
            <div className="pane side" data-pane="side">
                {tabs(["device", "install", "settings"], side, "side-tabs wide-only")}
                <div className="side-body" key={side}>
                    {side === "device" && <Overview />}
                    {side === "install" && <Install />}
                    {side === "settings" && <Settings />}
                </div>
            </div>
            <BuildButtons className="build-bar phone-only" />
            {tabs(TABS, tab, "tab-bar phone-only")}
        </div>
    );
}
