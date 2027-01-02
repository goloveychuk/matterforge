/** From the code to a paired device: build it, get it onto a board, pair it. */

import { useEffect, type ReactNode } from "react";
import { fleet, isIdle, updateBoards, watchFleet } from "../app/fleet.ts";
import { choosePort, factoryReset, installOverUsb, serial, setErase } from "../app/serial.ts";
import { homeAssistant, onServer, support } from "../app/session.ts";
import { useStore } from "../app/store.ts";
import { ask, notify, notifyError } from "../app/ui.ts";
import { canBuild, newPairingCode, workspace } from "../app/workspace.ts";
import { webSerialHint } from "../serial/compat.ts";
import {
    DEFAULT_MATTER_DISCRIMINATOR,
    DEFAULT_MATTER_PASSCODE,
    DEFAULT_MATTER_PID,
    DEFAULT_MATTER_VID,
    encodeManualPairingCode,
    encodeMatterQrPayload,
    formatManualCode,
} from "../util/matter-qr.ts";
import { BoardRow } from "./boards.tsx";
import { BuildCard, downloadUpdate } from "./build.tsx";
import { Button, CopyButton, Icon, Menu, Notice, Progress, QrCode, Section, type IconName } from "./parts.tsx";

function Way({ icon, title, text, action, children }: { icon: IconName; title: string; text: ReactNode; action?: ReactNode; children?: ReactNode }) {
    return (
        <div className="card way">
            <header>
                <Icon name={icon} />
                <div className="grow">
                    <h3>{title}</h3>
                    <div className="dim small">{text}</div>
                </div>
                {action}
            </header>
            {children}
        </div>
    );
}

/** Whether installing can start: it builds first if needed. */
const useReady = () => useStore(workspace, s => canBuild(s) && !s.build?.running);

function OverMatter() {
    const project = useStore(workspace, s => s.project) ?? "";
    const debug = useStore(workspace, s => s.built?.target.debug);
    const nodes = useStore(fleet, s => s.nodes);
    const states = useStore(fleet, s => s.boards);
    const ready = useReady();
    useEffect(watchFleet, []);
    const ours = nodes.filter(node => node.project === project);
    const some = homeAssistant ? "Home Assistant sends the update, to Wi-Fi and Thread boards" : "Wi-Fi and Thread boards on the MatterForge fabric";
    const none = homeAssistant
        ? "No board in Home Assistant runs this yet. Install it over USB once, and pair it with Home Assistant."
        : "No board on the MatterForge fabric runs this yet. Install it over USB once, or add a running board in the list of devices.";
    return (
        <Way icon="mesh" title="Over Matter" text={ours.length ? some : none}>
            {ours.map(node => (
                <BoardRow
                    key={node.id}
                    node={node}
                    action={
                        node.joined && (
                            <Button kind="primary" disabled={!ready || !isIdle(node, states)} onClick={() => void updateBoards(project, [node], debug)}>
                                Update
                            </Button>
                        )
                    }
                />
            ))}
        </Way>
    );
}

function OverUsb() {
    const { hasPort, detail, flashing, flashed, erase } = useStore(serial, s => s);
    const ready = useReady();
    const hint = webSerialHint(support);
    if (hint) {
        return <Way icon="usb" title="USB cable" text={hint} />;
    }
    const reset = async () => {
        if (await ask({ title: "Factory reset the board?", text: "It forgets its Matter apps and its Thread network. The firmware stays.", yes: "Reset", danger: true })) {
            await factoryReset();
        }
    };
    return (
        <Way
            icon="usb"
            title="USB cable"
            text={hasPort && detail ? detail : "The first time, and after changing the pairing code or the signing key"}
            action={
                <>
                    <Button kind="primary" disabled={!ready || !!flashing} onClick={() => void installOverUsb().catch(notifyError)}>
                        Install
                    </Button>
                    <Menu
                        label="More for the USB board"
                        items={[
                            { label: hasPort ? "Choose another port" : "Choose the port", disabled: !!flashing, run: () => void choosePort() },
                            { label: "Factory reset…", danger: true, disabled: !!flashing, run: () => void reset().catch(notifyError) },
                        ]}
                    />
                </>
            }
        >
            {flashing && (
                <div>
                    <Progress label="Writing to the board" value={flashing.progress} />
                    <div className="dim small" role="status">
                        {flashing.text}
                    </div>
                </div>
            )}
            {flashed && <Notice level={flashed.ok ? "info" : "error"}>{flashed.text}</Notice>}
            <label className="check">
                <input type="checkbox" checked={erase} onChange={ev => setErase(ev.target.checked)} />
                <span>
                    Factory reset too
                    <small>A board that is still paired cannot be paired again without it</small>
                </span>
            </label>
        </Way>
    );
}

function AsFile() {
    const ready = useReady();
    return (
        <Way
            icon="file"
            title="Update file"
            text="update.ota, for the Matter server of Home Assistant or another OTA provider"
            action={
                <Button disabled={!ready} onClick={() => void downloadUpdate().catch(notifyError)}>
                    Download
                </Button>
            }
        />
    );
}

function Pairing() {
    const key = useStore(workspace, s => s.key);
    const radio = useStore(workspace, s => s.ir?.radio);
    const passcode = key?.passcode ?? DEFAULT_MATTER_PASSCODE;
    const discriminator = key?.discriminator ?? DEFAULT_MATTER_DISCRIMINATOR;
    const isDefault = passcode === DEFAULT_MATTER_PASSCODE && discriminator === DEFAULT_MATTER_DISCRIMINATOR;
    const code = formatManualCode(encodeManualPairingCode(discriminator, passcode));
    const payload = encodeMatterQrPayload(DEFAULT_MATTER_VID, DEFAULT_MATTER_PID, discriminator, passcode, 0x02);
    const change = async (unique: boolean) => {
        const yes = await ask({
            title: unique ? "Make a new pairing code?" : "Use the public test code?",
            text: "Boards keep the old code until you install this again over USB.",
            yes: unique ? "New code" : "Use test code",
        });
        if (yes) {
            await newPairingCode(unique).then(() => notify("Install it over USB again to use the new code"), notifyError);
        }
    };
    return (
        <Section
            title="Pair"
            aside={
                <Menu
                    label="More for the pairing code"
                    items={[
                        { label: "New code…", run: () => void change(true) },
                        { label: "Use the public test code…", disabled: isDefault, run: () => void change(false) },
                    ]}
                />
            }
        >
            <div className="card pairing">
                <QrCode payload={payload} />
                <div>
                    <div className="code-row">
                        <span className="pairing-code">{code}</span>
                        <CopyButton text={code} label="Copy the pairing code" />
                    </div>
                    <p>
                        Scan it in Home Assistant or Apple Home after installing over USB.
                        {radio !== "wifi" && radio && " It needs a Thread border router, like a HomePod or a SkyConnect."}
                    </p>
                    <p className="dim small">
                        {key ? (isDefault ? "This is the public test code: anyone in reach can pair the board." : "The code of this device.") : "The public test code, until the first build makes one for this device."}
                    </p>
                    <div className="code-row dim small mono">
                        <span className="payload">{payload}</span>
                        <CopyButton text={payload} label="Copy the text of the QR code" />
                    </div>
                    <p className="dim small mono">
                        PIN {passcode}, discriminator {discriminator}
                    </p>
                </div>
            </div>
        </Section>
    );
}

export function Install() {
    return (
        <>
            <Section title="Build">
                <BuildCard />
            </Section>
            <Section title="Install" aside={<span className="dim small">Builds first if something changed</span>}>
                {onServer && <OverMatter />}
                <OverUsb />
                <AsFile />
            </Section>
            <Pairing />
        </>
    );
}
