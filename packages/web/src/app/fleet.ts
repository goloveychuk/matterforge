/** Boards on the Matter fabric of Home Assistant or on MatterForge's own, through the server. */

import { STEP_TITLES, type Step } from "../build/builder.ts";
import { FabricError, type FabricNode, type NodeId, type NodeStatus, type PairingWindow } from "../ota/fabric.ts";
import { errorMessage } from "../util/format.ts";
import { fabric, onServer, serverProjects } from "./session.ts";
import { Store } from "./store.ts";
import { ask, notify } from "./ui.ts";
import { buildFor } from "./workspace.ts";

const PAIRING_MINUTES = 15;

/** What is known of a board, besides what the server says of it. */
export interface BoardState {
    status?: NodeStatus;
    error?: string;
    /** What is being done with it right now. */
    busy?: string;
    window?: PairingWindow;
}

interface Fleet {
    nodes: readonly FabricNode[];
    loaded: boolean;
    problem: FabricError | undefined;
    boards: Readonly<Record<NodeId, BoardState>>;
}

export const fleet = new Store<Fleet>({ nodes: [], loaded: false, problem: undefined, boards: {} });

function patch(id: NodeId, state: Partial<BoardState>) {
    const { boards } = fleet.get();
    fleet.set({ boards: { ...boards, [id]: { ...boards[id], ...state } } });
}

export const isUpdating = (node: FabricNode) => !!node.push && !node.push.final;
/** `boards` is an argument so that components subscribe to it: it changes without `nodes`. */
export const isIdle = (node: FabricNode, boards: Fleet["boards"]) => !isUpdating(node) && !boards[node.id]?.busy;

/* ---------------------------------------------------------------------------------------------------------------- */
/* polling                                                                                                           */

let watchers = 0;
let timer: ReturnType<typeof setTimeout> | undefined;

/** Keeps the list up to date until the returned function is called. */
export function watchFleet(): () => void {
    if (!onServer) {
        return () => undefined;
    }
    if (++watchers === 1) {
        void poll();
    }
    return () => {
        if (--watchers === 0) {
            clearTimeout(timer);
        }
    };
}

async function load() {
    const nodes = await fabric.nodes();
    const { nodes: before, loaded, problem } = fleet.get();
    if (!loaded || problem || JSON.stringify(nodes) !== JSON.stringify(before)) {
        fleet.set({ nodes, loaded: true, problem: undefined });
    }
}

async function poll() {
    clearTimeout(timer);
    if (!document.hidden) {
        try {
            await load();
        } catch (err) {
            const problem = err instanceof FabricError ? err : new FabricError("failed", errorMessage(err));
            if (problem.message !== fleet.get().problem?.message) {
                fleet.set({ problem });
            }
        }
        const { nodes, boards, problem } = fleet.get();
        for (const node of nodes) {
            const board = boards[node.id];
            if (board?.window && board.window.expiresAt <= Date.now()) {
                patch(node.id, { window: undefined, status: undefined }); // another app may have joined
            } else if (node.joined && !problem && !board?.status && !board?.error && !board?.busy) {
                void checkBoard(node);
            }
        }
    }
    if (watchers) {
        clearTimeout(timer);
        timer = setTimeout(() => void poll(), fleet.get().problem ? 5000 : 1000);
    }
}

/* ---------------------------------------------------------------------------------------------------------------- */
/* actions                                                                                                           */

/** One thing at a time per board; the result or the error stays with it. */
async function run(node: FabricNode, busy: string, work: () => Promise<Partial<BoardState>>): Promise<void> {
    if (fleet.get().boards[node.id]?.busy) {
        return;
    }
    patch(node.id, { busy, error: undefined });
    try {
        const result = await work();
        patch(node.id, { ...result, busy: undefined });
    } catch (err) {
        patch(node.id, { busy: undefined, error: errorMessage(err) });
    }
}

export const checkBoard = (node: FabricNode) => run(node, "Asking the board…", async () => ({ status: await fabric.status(node.id) }));

export const openPairing = (node: FabricNode) => run(node, "Opening pairing…", async () => ({ window: await fabric.openPairing(node.id, PAIRING_MINUTES) }));

export const closePairing = (node: FabricNode) =>
    run(node, "Closing pairing…", async () => {
        await fabric.closePairing(node.id);
        return { window: undefined, status: undefined }; // another app may have joined
    });

/** Rejects if it did not join. */
export async function pairBoard(code: string, name: string): Promise<void> {
    const node = await fabric.pair(code, name);
    notify(`"${node.name}" joined the MatterForge fabric`);
    await load();
}

/** The board `node` runs the project. */
export async function linkBoard(project: string, node: NodeId): Promise<void> {
    await serverProjects.link(project, node);
    await load();
}

/** From before Home Assistant sent the updates. */
export async function leaveOldFabric(node: FabricNode) {
    const { twin } = node;
    if (!twin || !(await ask({ title: `Take ${node.name} off the MatterForge fabric?`, text: "Home Assistant sends its updates now. It stays there, and in its other apps.", yes: "Take it off" }))) {
        return;
    }
    await run(node, "Leaving the MatterForge fabric…", async () => {
        await fabric.remove(twin);
        return { status: undefined };
    });
}

function forget(id: NodeId): Partial<BoardState> {
    fleet.set({ nodes: fleet.get().nodes.filter(n => n.id !== id) });
    return { status: undefined, window: undefined };
}

export async function removeBoard(node: FabricNode) {
    const yes = await ask(
        node.joined
            ? { title: `Remove ${node.name}?`, text: "It leaves the MatterForge fabric, and gets no more updates from here. It stays in its other apps.", yes: "Remove", danger: true }
            : {
                  title: `Stop waiting for ${node.name}?`,
                  text: "The board keeps its membership until it is flashed again, and would join without being listed here.",
                  yes: "Stop waiting",
                  danger: true,
              },
    );
    if (!yes) {
        return;
    }
    await run(node, "Removing…", async () => {
        try {
            await fabric.remove(node.id, !node.joined);
        } catch (err) {
            const only = node.joined && (await ask({ title: "Remove it only from this list?", text: `${errorMessage(err)}\n\nDo that if the board no longer exists.`, yes: "Remove from the list", danger: true }));
            if (!only) {
                throw err;
            }
            await fabric.remove(node.id, true);
        }
        return forget(node.id);
    });
}

function describeStep(steps: readonly Step[]): string {
    const step = steps.at(-1);
    return step ? `${STEP_TITLES[step.step]}${step.status === "running" && step.detail ? `: ${step.detail}` : "…"}` : "Waiting for another build…";
}

/** Builds a project and sends it to boards that run it, for one after the other. */
export async function updateBoards(project: string, nodes: readonly FabricNode[], debug = false): Promise<void> {
    let before: Promise<unknown> = Promise.resolve();
    await Promise.all(
        nodes.map(node =>
            run(node, "Waiting…", () => {
                const sent = before.then(async () => {
                    await buildFor(project, debug, {
                        node: node.id,
                        show: steps => {
                            const busy = describeStep(steps);
                            if (busy !== fleet.get().boards[node.id]?.busy) {
                                patch(node.id, { busy });
                            }
                        },
                    });
                    await load();
                    return { status: undefined }; // another version soon
                });
                before = sent.catch(() => undefined);
                return sent;
            }),
        ),
    );
}
