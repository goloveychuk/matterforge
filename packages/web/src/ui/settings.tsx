/** What is set up once for a device: its board and radio, its product ID and its signing key. */

import { useState } from "react";
import { onServer } from "../app/session.ts";
import { useStore } from "../app/store.ts";
import { ask, notify, notifyError } from "../app/ui.ts";
import { changeConfig, importKeyBackup, MATTER_TEST_VENDOR_ID, newKey, setProductId, workspace } from "../app/workspace.ts";
import { backupKey } from "../storage/keys.ts";
import { download, hex, toHex } from "../util/format.ts";
import { BoardFields } from "./board-fields.tsx";
import { Button, CopyButton, Notice, Section } from "./parts.tsx";

function BoardAndRadio() {
    const { board, radio } = useStore(workspace, s => s.config);
    return (
        <Section title="Board and radio">
            <div className="card">
                <p className="dim small">
                    They are <code>board</code> and <code>radio</code> in device.ts, and choose the firmware.
                </p>
                <BoardFields board={board} radio={radio} onChange={config => changeConfig(config) || notify("device.ts is written in another way: change board and radio there", "warn")} />
            </div>
        </Section>
    );
}

function ProductId() {
    const productId = useStore(workspace, s => s.productId);
    const made = useStore(workspace, s => s.built?.report.productId);
    const valid = /^([0-9a-f]{1,4})?$/i.test(productId);
    return (
        <Section title="Matter product ID">
            <div className="card">
                <label className="field">
                    <span>Hexadecimal, with vendor {hex(MATTER_TEST_VENDOR_ID)}</span>
                    <input value={productId} onChange={ev => setProductId(ev.target.value.trim())} placeholder={made !== undefined ? made.toString(16) : "made from the name"} maxLength={4} autoComplete="off" autoCapitalize="off" aria-invalid={!valid} />
                    <small>Leave it empty, unless devices in use have another one: updates only go to devices with the same</small>
                </label>
                {!valid && <Notice level="error">One to four digits of 0–9 and a–f</Notice>}
            </div>
        </Section>
    );
}

function SigningKey() {
    const key = useStore(workspace, s => s.key);
    const ready = useStore(workspace, s => onServer || !!s.ir);
    const [busy, setBusy] = useState(false);
    const run = async (work: () => Promise<void>, done: string) => {
        setBusy(true);
        await work().then(() => notify(done), notifyError);
        setBusy(false);
    };
    const replace = async () => {
        const yes =
            !key ||
            (await ask({
                title: "Replace the signing key?",
                text: "Boards that have the old one refuse every update, until you install over USB again. Export a backup first.",
                yes: "Replace it",
                danger: true,
            }));
        if (yes) {
            await run(newKey, "There is a new signing key");
        }
    };
    const choose = () => {
        const input = document.createElement("input");
        input.type = "file";
        input.accept = ".json,.key,application/json,text/plain";
        input.onchange = () => {
            const file = input.files?.[0];
            if (file) {
                void run(async () => importKeyBackup(await file.text()), "The signing key is imported");
            }
        };
        input.click();
    };
    return (
        <Section title="Signing key">
            <div className="card">
                <p className="small">
                    Boards only take updates that are signed with it. {onServer ? "It is on the server, in the folder of the device." : "It is only in this browser, and clearing the site data deletes it."} <b>Export a backup:</b> without the key, boards
                    have to be installed over USB again.
                </p>
                {key ? (
                    <dl className="facts">
                        <div>
                            <dt>Public key</dt>
                            <dd className="code-row">
                                <span className="mono payload">{toHex(key.publicKey)}</span>
                                <CopyButton text={toHex(key.publicKey)} label="Copy the public key" />
                            </dd>
                        </div>
                        <div>
                            <dt>Made</dt>
                            <dd>{new Date(key.createdAt).toLocaleString()}</dd>
                        </div>
                        <div>
                            <dt>Last build</dt>
                            <dd className="mono">{key.lastBundleSeq || "—"}</dd>
                        </div>
                    </dl>
                ) : (
                    <p className="dim">{ready ? "There is none yet: the first build makes one." : "Fix device.ts first: the key belongs to the name in it."}</p>
                )}
                <div className="actions">
                    <Button disabled={!key} onClick={() => key && void backupKey(key).then(backup => download(`${key.project}.matterforge-key.json`, JSON.stringify(backup, null, 2), "application/json"), notifyError)}>
                        Export
                    </Button>
                    <Button disabled={!ready || busy} onClick={choose}>
                        Import
                    </Button>
                    <Button kind={key ? "danger" : undefined} disabled={!ready || busy} onClick={() => void replace()}>
                        {key ? "Replace…" : "Make one now"}
                    </Button>
                </div>
            </div>
        </Section>
    );
}

export function Settings() {
    return (
        <>
            <BoardAndRadio />
            <SigningKey />
            {!onServer && <ProductId />}
        </>
    );
}
