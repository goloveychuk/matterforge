/** Step-by-step build progress, size report and artifact downloads. */

import type { BuildArtifacts, BuildReport, StepId, StepStatus } from "../worker/protocol.ts";
import { download, formatBytes } from "../util/format.ts";
import { h } from "./dom.ts";

export const STEPS: readonly { id: StepId; title: string; tool: string }[] = [
    { id: "runtime", title: "IR → ES5 runtime", tool: "mf-wasm (swc)" },
    { id: "bytecode", title: "ES5 → 32-bit bytecode", tool: "mquickjs.wasm" },
    { id: "logic", title: "Signed logic.lbc", tool: "mf-wasm (Ed25519)" },
    { id: "fctry", title: "fctry.bin (verify key)", tool: "mf-wasm (NVS)" },
    { id: "sdk", title: "Prebuilt SDK", tool: "OPFS / IndexedDB cache" },
    { id: "manifest", title: "device_manifest.o", tool: "ELF32 RISC-V emitter" },
    { id: "link", title: "Link + cluster treeshaking", tool: "ld.wasm @link.rsp" },
    { id: "image", title: "firmware.bin", tool: "elf_to_esp32_bin" },
    { id: "ota", title: "Matter OTA images", tool: "mf-wasm (0x1BEEF11E)" },
];

export interface StepState {
    status: StepStatus;
    detail?: string;
    ms?: number;
    progress?: number;
}

const ICON: Record<StepStatus, string> = { pending: "○", running: "◌", done: "✓", skipped: "–", failed: "✗" };

export function renderSteps(steps: Map<StepId, StepState>): HTMLElement {
    return h(
        "ol",
        { class: "steps" },
        STEPS.map(s => {
            const st = steps.get(s.id) ?? { status: "pending" as const };
            return h(
                "li",
                { class: `step ${st.status}` },
                h("span", { class: "icon" }, ICON[st.status]),
                h(
                    "div",
                    { class: "step-body" },
                    h("div", { class: "step-title" }, h("b", null, s.title), h("span", { class: "dim small" }, ` ${s.tool}`), st.ms !== undefined ? h("span", { class: "ms" }, `${st.ms.toFixed(0)} ms`) : null),
                    st.detail ? h("div", { class: "step-detail" }, st.detail) : null,
                    st.status === "running" && st.progress !== undefined ? h("progress", { max: 1, value: st.progress }) : null,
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

export function renderReport(report: BuildReport, artifacts: BuildArtifacts): HTMLElement {
    const files = Object.entries(artifacts.files).sort(([, a], [, b]) => (a.offset ?? 1e9) - (b.offset ?? 1e9));
    return h(
        "div",
        { class: "report" },
        h(
            "div",
            { class: "kpis" },
            kpi("firmware.bin", report.firmwareBytes !== undefined ? formatBytes(report.firmwareBytes) : "—"),
            kpi("headroom", report.headroomBytes !== undefined ? formatBytes(report.headroomBytes) : "—"),
            kpi("logic.lbc", report.logicBytes !== undefined ? formatBytes(report.logicBytes) : "—"),
            kpi("link", report.linkMs !== undefined ? `${report.linkMs.toFixed(0)} ms` : "—"),
            kpi("clusters", `${report.clustersLinked.length} / 12`),
            kpi("total", `${(report.totalMs / 1000).toFixed(2)} s`),
        ),
        report.firmwareBytes !== undefined ? meter("ota_0 slot (1,920 KiB)", report.firmwareBytes, report.otaSlotBytes, `${report.sdkVersion}`) : null,
        report.logicBytes !== undefined ? meter("logic_a slot (64 KiB)", report.logicBytes, report.logicSlotBytes, report.bytecodeBytes ? `bytecode ${formatBytes(report.bytecodeBytes)}` : undefined) : null,
        report.flashCode !== undefined
            ? h(
                  "div",
                  { class: "dim small mono" },
                  `flash code ${formatBytes(report.flashCode)} · flash rodata ${formatBytes(report.flashData ?? 0)} · RAM data ${formatBytes(report.ramData ?? 0)} · bss ${formatBytes(report.ramBss ?? 0)}`,
              )
            : null,
        report.wrappersKept ? h("div", { class: "dim small" }, `linked cluster wrappers: ${report.wrappersKept.join(", ") || "none"}`) : null,
        h(
            "table",
            { class: "grid artifacts" },
            h("thead", null, h("tr", null, h("th", null, "artifact"), h("th", null, "offset"), h("th", null, "size"), h("th", null, ""))),
            h(
                "tbody",
                null,
                files.map(([name, f]) =>
                    h(
                        "tr",
                        null,
                        h("td", { class: "mono" }, name),
                        h("td", { class: "mono dim" }, f.offset !== undefined ? `0x${f.offset.toString(16).toUpperCase()}` : ""),
                        h("td", { class: "mono" }, formatBytes(f.data.length)),
                        h("td", null, h("button", { class: "btn small", onclick: () => download(name, f.data) }, "↓")),
                    ),
                ),
            ),
        ),
    );
}

function kpi(label: string, value: string) {
    return h("div", { class: "kpi" }, h("div", { class: "kpi-value" }, value), h("div", { class: "kpi-label" }, label));
}
