/** The `name`, `board` and `radio` in the text of a device.ts: `defineDevice({ name: "…", board: boards.…, radio: "…" }, …)`. */

import type { Radio } from "../../sdk/src/ir.ts";
import { boards, type Board, type BoardKey } from "../../sdk/src/boards.ts";

export interface DeviceConfig {
    name?: string;
    board?: BoardKey;
    /** Without one in the text, the first of the board. */
    radio?: Radio;
}

export const BOARDS: Readonly<Record<BoardKey, Board>> = boards;

/** The first argument of defineDevice, without its braces. */
const META = /(\bdefineDevice\(\s*\{)((?:"(?:[^"\\\n]|\\.)*"|[^{}"])*)(\})/;
const FIELDS = {
    name: /(\bname:\s*)("(?:[^"\\\n]|\\.)*")/,
    board: /(\bboard:\s*)(boards\.\w+)/,
    radio: /(\bradio:\s*)("[^"\n]*")/,
};

function parse(literal: string | undefined): string | undefined {
    try {
        return literal === undefined ? undefined : (JSON.parse(literal) as string);
    } catch {
        return undefined; // an escape that JSON does not have
    }
}

export function readConfig(source: string): DeviceConfig {
    const meta = META.exec(source)?.[2] ?? "";
    const literal = (field: keyof typeof FIELDS) => FIELDS[field].exec(meta)?.[2];
    const key = literal("board")?.slice("boards.".length);
    const board = key && Object.hasOwn(boards, key) ? (key as BoardKey) : undefined;
    const radio = parse(literal("radio")) as Radio | undefined;
    return { name: parse(literal("name")), board, radio: radio ?? (board && BOARDS[board].radios[0]) };
}

/** Where the board is in the text, and next to it the radio. Both 1-based. */
export function findBoard(source: string): { line: number; column: number } | undefined {
    const found = META.exec(source);
    const board = found && FIELDS.board.exec(found[2]);
    if (!board) {
        return undefined;
    }
    const before = source.slice(0, found.index + found[1].length + board.index).split("\n");
    return { line: before.length, column: before.at(-1)!.length + 1 };
}

/** `undefined`: the text is not in a form that this can change. */
export function writeConfig(source: string, config: DeviceConfig): string | undefined {
    const found = META.exec(source);
    if (!found) {
        return undefined;
    }
    let meta = found[2];
    for (const field of ["name", "board", "radio"] as const) {
        const value = config[field];
        if (value === undefined) {
            continue;
        }
        const literal = field === "board" ? `boards.${value}` : JSON.stringify(value);
        if (FIELDS[field].test(meta)) {
            meta = meta.replace(FIELDS[field], (_, head: string) => head + literal);
        } else if (field === "radio" && !/\bradio\b/.test(meta) && FIELDS.board.test(meta)) {
            meta = meta.replace(FIELDS.board, board => `${board}, radio: ${literal}`);
        } else {
            return undefined;
        }
    }
    const from = found.index + found[1].length;
    return source.slice(0, from) + meta + source.slice(from + found[2].length);
}

/** Targets used to be picked next to the source: a battery device picked there has only "thread" in its source. */
export function adoptTarget(source: string, target: string | null | undefined): string {
    const battery = target?.replace(/-debug$/, "").endsWith("-thread-mtd");
    return (battery && readConfig(source).radio === "thread" && writeConfig(source, { radio: "thread-mtd" })) || source;
}
