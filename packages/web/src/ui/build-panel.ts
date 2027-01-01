/** Step-by-step build progress, size report and artifact downloads. */

import type { Built, Step, StepId } from "../build/builder.ts";
import { download, formatBytes } from "../util/format.ts";
import { h } from "./dom.ts";

export const TITLES: Record<StepId, string> = {
    runtime: "device.ts → ES5 runtime",
    bytecode: "ES5 → 32-bit bytecode (mquickjs)",
    logic: "Signed logic.lbc and factory data",
    sdk: "Firmware SDK",
    link: "Link the clusters it needs (GNU ld)",
    image: "firmware.bin and signed update",
    send: "Update the device",
};
const ORDER: readonly StepId[] = ["runtime", "bytecode", "logic", "sdk", "link", "image"];
const ICON = { pending: "○", running: "◌", done: "✓", failed: "✗" };

export function renderSteps(steps: readonly Step[]): HTMLElement {
    const shown = [...ORDER, ...steps.map(s => s.step).filter(id => !ORDER.includes(id))];
    return h(
        "ol",
        { class: "steps" },
        shown.map(id => {
            const step = steps.find(s => s.step === id);
            const status = step?.status ?? "pending";
            return h(
                "li",
                { class: `step ${status}` },
                h("span", { class: "icon" }, ICON[status]),
                h(
                    "div",
                    { class: "step-body" },
                    h("div", { class: "step-title" }, h("b", null, TITLES[id]), step?.ms !== undefined ? h("span", { class: "ms" }, `${step.ms.toFixed(0)} ms`) : null),
                    step?.detail ? h("div", { class: "step-detail" }, step.detail) : null,
                    step?.status === "running" && step.progress !== undefined ? h("progress", { max: 1, value: step.progress }) : null,
                ),
            );
        }),
    );
}

function meter(label: string, used: number, capacity: number, extra?: string) {
    const pct = Math.min(100, (used / capacity) * 100);
    return h(
        "div",
        { class: "meter" },
        h("div", { class: "meter-label" }, h("span", null, label), h("span", { class: "mono" }, `${formatBytes(used)} / ${formatBytes(capacity)} · ${pct.toFixed(1)}%`)),
        h("div", { class: "meter-bar" }, h("div", { class: `meter-fill ${pct > 95 ? "bad" : pct > 85 ? "warn" : ""}`, style: `width:${pct}%` })),
        extra ? h("div", { class: "dim small" }, extra) : null,
    );
}

export function renderReport({ report, files, totalMs }: Built, failed: (err: unknown) => void): HTMLElement {
    const sorted = [...files].sort((a, b) => (a.offset ?? 1e9) - (b.offset ?? 1e9));
    return h(
        "div",
        { class: "report" },
        h(
            "div",
            { class: "kpis" },
            kpi("firmware.bin", formatBytes(report.firmwareBytes)),
            kpi("headroom", formatBytes(report.otaSlotBytes - report.firmwareBytes)),
            kpi("logic.lbc", formatBytes(report.logicBytes)),
            kpi("clusters", `${report.clusters.length} / 12`),
            kpi("total", `${(totalMs / 1000).toFixed(2)} s`),
        ),
        meter("ota_0 slot", report.firmwareBytes, report.otaSlotBytes, `${report.sdk} · ESP-IDF ${report.idfVersion} · esp_matter ${report.espMatterVersion}`),
        meter("logic_a slot", report.logicBytes, report.logicSlotBytes, `bytecode ${formatBytes(report.bytecodeBytes)}`),
        h(
            "div",
            { class: "dim small mono" },
            `flash code ${formatBytes(report.flashCode)} · flash rodata ${formatBytes(report.flashData)} · RAM data ${formatBytes(report.ramData)} · bss ${formatBytes(report.ramBss)}`,
        ),
        h("div", { class: "dim small" }, `linked clusters: ${report.clusters.join(", ") || "none"}`),
        h(
            "table",
            { class: "grid artifacts" },
            h("thead", null, h("tr", null, h("th", null, "artifact"), h("th", null, "offset"), h("th", null, "size"), h("th", null, ""))),
            h(
                "tbody",
                null,
                sorted.map(file =>
                    h(
                        "tr",
                        null,
                        h("td", { class: "mono" }, file.name),
                        h("td", { class: "mono dim" }, file.offset !== undefined ? `0x${file.offset.toString(16).toUpperCase()}` : ""),
                        h("td", { class: "mono" }, formatBytes(file.bytes)),
                        h("td", null, h("button", { class: "btn small", onclick: () => void file.data().then(data => download(file.name, data), failed) }, "↓")),
                    ),
                ),
            ),
        ),
    );
}

function kpi(label: string, value: string) {
    return h("div", { class: "kpi" }, h("div", { class: "kpi-value" }, value), h("div", { class: "kpi-label" }, label));
}
