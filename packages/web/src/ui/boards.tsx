/** Boards on Matter, as rows: in the list below their project, and where updates are sent. */

import { useEffect, useState, type ReactNode } from "react";
import { checkBoard, closePairing, fleet, isUpdating, leaveOldFabric, openPairing, removeBoard } from "../app/fleet.ts";
import { useStore } from "../app/store.ts";
import { describeApps, describePush, type FabricNode, type PairingWindow } from "../ota/fabric.ts";
import { Button, CopyButton, Menu, Notice, Progress, QrCode } from "./parts.tsx";

function Countdown({ until }: { until: number }) {
    const left = () => Math.max(0, Math.round((until - Date.now()) / 1000));
    const [seconds, setSeconds] = useState(left);
    useEffect(() => {
        const timer = setInterval(() => setSeconds(left()), 1000);
        return () => clearInterval(timer);
    }, [until]);
    return (
        <span className="mono">
            {Math.floor(seconds / 60)}:{String(seconds % 60).padStart(2, "0")}
        </span>
    );
}

function PairingCard({ node, window, busy }: { node: FabricNode; window: PairingWindow; busy: boolean }) {
    return (
        <div className="pairing">
            <QrCode payload={window.qr} />
            <div>
                <div className="code-row">
                    <span className="pairing-code">{window.manualCode}</span>
                    <CopyButton text={window.manualCode} label="Copy the pairing code" />
                </div>
                <p>
                    Add it in the other app within <Countdown until={window.expiresAt} />.
                </p>
                <Button disabled={busy} onClick={() => void closePairing(node)}>
                    Close pairing
                </Button>
            </div>
        </div>
    );
}

export function BoardRow({ node, action }: { node: FabricNode; action?: ReactNode }) {
    const { status, error, busy, window } = useStore(fleet, s => s.boards[node.id]) ?? {};
    const updating = isUpdating(node);
    const idle = !busy && !updating;
    const failed = node.push?.state === "failed" || node.push?.state === "rolledBack";
    const health = !node.joined || busy || updating ? "busy" : error ? "bad" : status ? "ok" : "";
    const alone = node.homeAssistant && status?.apps.every(app => app.ours);
    const facts = status && `Version ${status.version}${alone ? "" : `, also in ${describeApps(status.apps)}`}`;
    return (
        <div className="board">
            <div className="board-head">
                <span className={`lamp ${health}`} />
                <div className="grow">
                    <b>{node.name}</b> {!node.homeAssistant && <span className="dim">#{node.id}</span>}
                    <div className="dim small" role="status">
                        {!node.joined ? "Pair it with Home Assistant or Apple Home: it then joins here by itself" : busy || (node.push && !failed ? describePush(node.push) : facts) || (error ? "Does not answer" : "")}
                    </div>
                </div>
                {action}
                <Menu
                    label={`More for ${node.name}`}
                    items={[
                        node.joined && !node.homeAssistant && { label: "Pair with another app", disabled: !idle || !!window, run: () => void openPairing(node) },
                        node.joined && { label: "Check again", disabled: !idle, run: () => void checkBoard(node) },
                        !!node.twin && { label: "Leave the MatterForge fabric…", disabled: !idle, run: () => void leaveOldFabric(node) },
                        !node.homeAssistant && { label: node.joined ? "Remove…" : "Stop waiting…", danger: true, disabled: !idle, run: () => void removeBoard(node) },
                    ]}
                />
            </div>
            {updating && <Progress label={`Update of ${node.name}`} value={node.push?.state === "downloading" ? Number(node.push.detail) / 100 : undefined} />}
            {failed && node.push && <Notice level="error">{describePush(node.push)}</Notice>}
            {error && <Notice level="error">{error}</Notice>}
            {window && <PairingCard node={node} window={window} busy={!!busy} />}
        </div>
    );
}
