/** The start page: every device.ts, and the boards that run it. */

import { useEffect, useState, type FormEvent } from "react";
import { fleet, isIdle, linkBoard, pairBoard, updateBoards, watchFleet } from "../app/fleet.ts";
import { createProject, library, refreshLibrary, titleOf } from "../app/library.ts";
import { findInBrowser, homeAssistant, moveFromBrowser, onServer } from "../app/session.ts";
import { useStore } from "../app/store.ts";
import { ask, notify, notifyError, openDevice } from "../app/ui.ts";
import { removeProject, workspace } from "../app/workspace.ts";
import type { BrowserDevice } from "../browser-devices.ts";
import { BOARDS, readConfig } from "../device-config.ts";
import type { FabricNode } from "../ota/fabric.ts";
import { projectName, type ProjectInfo } from "../projects.ts";
import { TEMPLATES, type DeviceTemplate } from "../templates/index.ts";
import { ago, download, errorMessage } from "../util/format.ts";
import { BoardFields, describeConfig } from "./board-fields.tsx";
import { BoardRow } from "./boards.tsx";
import { BuildProgress } from "./build.tsx";
import { Button, Dialog, IconButton, Menu, Notice } from "./parts.tsx";

async function askToRemove(project: ProjectInfo, title: string) {
    const yes = await ask({
        title: `Delete ${title}?`,
        text: `${onServer ? "Its folder, with the signing key, moves to .trash on the server." : "Its code is only in this browser, and is gone then."} Boards that run it keep working, but get no more updates without it.`,
        yes: "Delete",
        danger: true,
    });
    if (yes) {
        await removeProject(project.name).catch(notifyError);
    }
}

function ProjectCard({ project, boards }: { project: ProjectInfo; boards: readonly FabricNode[] }) {
    const building = useStore(workspace, s => (s.project === project.name && s.build?.running ? s.build : undefined));
    // The open one can be newer than the list
    const config = useStore(workspace, s => (s.project === project.name ? s.config : undefined)) ?? readConfig(project.source);
    const title = config.name ?? project.name;
    const states = useStore(fleet, s => s.boards);
    const ready = boards.filter(node => node.joined);
    const idle = ready.filter(node => isIdle(node, states));
    return (
        <article className="card project">
            <header>
                <button type="button" className="project-title grow" onClick={() => openDevice(project.name)}>
                    <h2>{title}</h2>
                    <span className="dim small">
                        {describeConfig(config)}
                        {projectName(title) !== project.name && ` · ${project.name}`} · {ago(project.modified)}
                    </span>
                </button>
                <Menu label={`More for ${title}`} items={[{ label: "Delete…", danger: true, run: () => void askToRemove(project, title) }]} />
            </header>
            {building && !boards.length && <BuildProgress build={building} />}
            {boards.map(node => (
                <BoardRow key={node.id} node={node} />
            ))}
            <footer>
                <Button icon="code" onClick={() => openDevice(project.name)}>
                    Edit
                </Button>
                {ready.length ? (
                    <Button icon="mesh" kind="primary" disabled={!!building || !idle.length} title="Builds it and sends the update" onClick={() => void updateBoards(project.name, idle)}>
                        {ready.length > 1 ? `Update ${ready.length} boards` : "Update"}
                    </Button>
                ) : (
                    <Button icon="install" onClick={() => openDevice(project.name, "install")}>
                        Install
                    </Button>
                )}
            </footer>
        </article>
    );
}

function LooseBoard({ node, list }: { node: FabricNode; list: readonly ProjectInfo[] }) {
    return (
        <article className="card">
            <BoardRow node={node} />
            {list.length > 0 && (
                <label className="field">
                    <span>What does it run?</span>
                    <select value="" onChange={ev => void linkBoard(ev.target.value, node.id).catch(notifyError)}>
                        <option value="">Choose the device, to send it updates</option>
                        {list.map(project => (
                            <option key={project.name} value={project.name}>
                                {titleOf(project)}
                            </option>
                        ))}
                    </select>
                </label>
            )}
        </article>
    );
}

/** Before the server kept devices, the browser did. */
function InBrowser() {
    const [devices, setDevices] = useState<readonly BrowserDevice[]>([]);
    useEffect(() => void findInBrowser().then(setDevices, notifyError), []);
    const move = async (device: BrowserDevice) => {
        try {
            notify(`${await moveFromBrowser(device)} is on the server now`);
            setDevices(list => list.filter(d => d !== device));
        } catch (err) {
            notifyError(err);
        }
        await refreshLibrary();
    };
    return (
        devices.length > 0 && (
            <>
                <h2 className="group">Still in this browser</h2>
                <p className="dim">The server keeps devices and signing keys now. Without its key, a board takes no more updates.</p>
                <div className="grid">
                    {devices.map(device => {
                        const { name, key, source } = device;
                        return (
                            <article key={`${name} ${!!key}`} className="card">
                                <h3>{name}</h3>
                                {source === undefined && <p className="dim small">Its device.ts is not here: create the device, and import the key in its Settings.</p>}
                                <div className="actions">
                                    {source !== undefined && <Button onClick={() => void move(device)}>Move to the server</Button>}
                                    {key && <Button onClick={() => download(`${name}.matterforge-key.json`, JSON.stringify(key, null, 2), "application/json")}>Export key</Button>}
                                </div>
                            </article>
                        );
                    })}
                </div>
            </>
        )
    );
}

function NewDevice({ template: first, onClose }: { template: DeviceTemplate; onClose(): void }) {
    const [template, setTemplate] = useState(first);
    const [name, setName] = useState("");
    const [{ board, radio }, setConfig] = useState(() => readConfig(first.source));
    const [error, setError] = useState("");
    const own = readConfig(template.source);
    const create = async (ev: FormEvent) => {
        ev.preventDefault();
        try {
            openDevice(await createProject(template, { name: name.trim(), board, radio }));
        } catch (err) {
            setError(errorMessage(err));
        }
    };
    return (
        <Dialog title="New device" onClose={onClose}>
            <form onSubmit={ev => void create(ev)}>
                <label className="field">
                    <span>Name</span>
                    <input value={name} onChange={ev => setName(ev.target.value)} placeholder="Kitchen lamp" maxLength={32} required autoComplete="off" />
                    <small>Home Assistant and Apple Home show it</small>
                </label>
                <fieldset className="field">
                    <legend>Start from</legend>
                    <div className="choices">
                        {TEMPLATES.map(t => (
                            <label key={t.id} className="choice">
                                <input
                                    type="radio"
                                    name="template"
                                    checked={t === template}
                                    onChange={() => {
                                        setTemplate(t);
                                        setConfig(readConfig(t.source));
                                    }}
                                />
                                <b>{t.title}</b>
                                <small>{t.description}</small>
                            </label>
                        ))}
                    </div>
                </fieldset>
                <BoardFields board={board} radio={radio} onChange={setConfig} />
                {board !== own.board && own.board && <Notice level="warn">The pins in this template are for the {BOARDS[own.board].title}: change them in device.ts.</Notice>}
                {error && <Notice level="error">{error}</Notice>}
                <footer>
                    <Button onClick={onClose}>Cancel</Button>
                    <Button kind="primary" type="submit">
                        Create
                    </Button>
                </footer>
            </form>
        </Dialog>
    );
}

function AddBoard({ onClose }: { onClose(): void }) {
    const [code, setCode] = useState("");
    const [name, setName] = useState("");
    const [error, setError] = useState("");
    const [pairing, setPairing] = useState(false);
    const pair = async (ev: FormEvent) => {
        ev.preventDefault();
        setPairing(true);
        setError("");
        try {
            await pairBoard(code.trim(), name.trim());
            onClose();
        } catch (err) {
            setError(errorMessage(err));
            setPairing(false);
        }
    };
    return (
        <Dialog title="Add a running board" onClose={onClose}>
            {onServer ? (
                <form onSubmit={ev => void pair(ev)}>
                    <p className="dim">Pair the board with Home Assistant or Apple Home first. Then use “Share device” there, and enter the code here.</p>
                    <label className="field">
                        <span>Pairing code</span>
                        <input value={code} onChange={ev => setCode(ev.target.value)} placeholder="1234-567-8901 or MT:…" required autoComplete="off" autoCapitalize="characters" />
                    </label>
                    <label className="field">
                        <span>Name, if you want another</span>
                        <input value={name} onChange={ev => setName(ev.target.value)} autoComplete="off" />
                    </label>
                    {error && <Notice level="error">Pairing failed: {error}</Notice>}
                    {pairing && <Notice>This can take a minute or two.</Notice>}
                    <footer>
                        <Button onClick={onClose}>Cancel</Button>
                        <Button kind="primary" type="submit" disabled={pairing}>
                            {pairing ? "Pairing…" : "Pair"}
                        </Button>
                    </footer>
                </form>
            ) : (
                <p>
                    Updates over Matter need a server, which then also builds and keeps the devices. Install the Home Assistant integration, or run <code>matterforge serve</code> on your computer and open the link that it prints.
                </p>
            )}
        </Dialog>
    );
}

export function Home() {
    const { list, error } = useStore(library, s => s);
    const nodes = useStore(fleet, s => s.nodes);
    const problem = useStore(fleet, s => s.problem);
    const [template, setTemplate] = useState<DeviceTemplate>();
    const [adding, setAdding] = useState(false);
    useEffect(() => void refreshLibrary(), []);
    useEffect(watchFleet, []);
    const loose = nodes.filter(node => !list?.some(p => p.name === node.project));
    return (
        <div className="home">
            <header className="bar">
                {homeAssistant && <IconButton icon="menu" label="Home Assistant menu" onClick={() => homeAssistant?.toggleMenu()} />}
                <h1 className="grow">MatterForge</h1>
                {!homeAssistant && (
                    <Button kind="quiet" onClick={() => setAdding(true)}>
                        Add running board
                    </Button>
                )}
                {!!list?.length && (
                    <Button kind="primary" icon="plus" className="new-device" onClick={() => setTemplate(TEMPLATES[0])}>
                        New device
                    </Button>
                )}
            </header>
            <main>
                {problem?.kind === "locked" ? (
                    <Notice level="error">This page has no access: open the link that `matterforge serve` printed.</Notice>
                ) : (
                    <>
                        {error && <Notice level="error">{error}</Notice>}
                        {problem && problem.message !== error && <Notice level="warn">Boards on Matter: {problem.message}</Notice>}
                    </>
                )}
                {list?.length === 0 && (
                    <div className="welcome">
                        <h2>Make a Matter device from an ESP32</h2>
                        <p className="dim">Write what it does in TypeScript, build the firmware in this browser, and install it. Start from one of these:</p>
                        <div className="grid">
                            {TEMPLATES.map(t => (
                                <button key={t.id} type="button" className="card template" onClick={() => setTemplate(t)}>
                                    <h3>{t.title}</h3>
                                    <p>{t.description}</p>
                                    <span className="dim small">{describeConfig(readConfig(t.source))}</span>
                                </button>
                            ))}
                        </div>
                    </div>
                )}
                <div className="grid">
                    {list?.map(project => (
                        <ProjectCard key={project.name} project={project} boards={nodes.filter(node => node.project === project.name)} />
                    ))}
                </div>
                {loose.length > 0 && list && (
                    <>
                        <h2 className="group">{homeAssistant ? "Other boards in Home Assistant" : "Other boards on the fabric"}</h2>
                        <div className="grid">
                            {loose.map(node => (
                                <LooseBoard key={node.id} node={node} list={list} />
                            ))}
                        </div>
                    </>
                )}
                {onServer && list && <InBrowser />}
            </main>
            {template && <NewDevice template={template} onClose={() => setTemplate(undefined)} />}
            {adding && <AddBoard onClose={() => setAdding(false)} />}
        </div>
    );
}
