/** Chooses the board and radio of a new device. After that, they are only in its device.ts. */

import { useId } from "react";
import type { Radio } from "../../../sdk/src/ir.ts";
import type { BoardKey } from "../../../sdk/src/boards.ts";
import { BOARDS, type DeviceConfig } from "../device-config.ts";
import { chipLabel, RADIOS, TARGETS } from "../targets.ts";

/** Those that there is firmware for. */
const USABLE = (Object.keys(BOARDS) as BoardKey[]).filter(key => TARGETS.some(t => t.chip === BOARDS[key].chip));

/** "ESP32-C6 · Wi-Fi" */
export function describeConfig({ board, radio }: DeviceConfig): string {
    return [board && chipLabel(BOARDS[board].chip), radio && (RADIOS[radio]?.label ?? radio)].filter(Boolean).join(" · ");
}

export function BoardFields({ board, radio, onChange }: { board?: BoardKey; radio?: Radio; onChange(config: { board: BoardKey; radio: Radio }): void }) {
    const group = useId();
    const radios = board ? BOARDS[board].radios : [];
    return (
        <>
            <label className="field">
                <span>Board</span>
                <select
                    value={board ?? ""}
                    onChange={ev => {
                        const next = ev.target.value as BoardKey;
                        onChange({ board: next, radio: radio && BOARDS[next].radios.includes(radio) ? radio : BOARDS[next].radios[0] });
                    }}
                >
                    {!(board && USABLE.includes(board)) && <option value={board ?? ""}>{board ? BOARDS[board].title : "Choose…"}</option>}
                    {USABLE.map(key => (
                        <option key={key} value={key}>
                            {BOARDS[key].title}
                        </option>
                    ))}
                </select>
            </label>
            {board && (
                <fieldset className="field">
                    <legend>Radio</legend>
                    <div className="choices">
                        {radios.map(value => (
                            <label key={value} className="choice">
                                <input type="radio" name={group} checked={radio === value} onChange={() => onChange({ board, radio: value })} />
                                <b>{RADIOS[value].label}</b>
                                <small>{RADIOS[value].detail}</small>
                            </label>
                        ))}
                    </div>
                </fieldset>
            )}
        </>
    );
}
