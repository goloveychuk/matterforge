/** Live Device Topology Card: what `defineDevice` produced, validated against Matter 1.6.1 (@matter/model). */

import type { BusIR, DeviceBuildIR, EndpointIR, LambdaIR } from "@matterforge/sdk";
// Plain data modules only: importing the SDK entry here would pull the @matter/model bundle into the main thread
import { boards } from "../../../sdk/src/boards.ts";
import { CLUSTERS, type ClusterSlug } from "../../../sdk/src/clusters.ts";
import type { Diagnostic } from "../dsl/evaluate.ts";
import type { Target } from "../targets.ts";
import { hex } from "../util/format.ts";
import { append, h } from "./dom.ts";

export interface TopologyState {
    ir?: DeviceBuildIR;
    diagnostics: readonly Diagnostic[];
    warnings: readonly string[];
    evalMs?: number;
    target: Target;
}

function busPins(bus: BusIR): [string, number][] {
    switch (bus.kind) {
        case "i2c":
            return [["SDA", bus.sda], ["SCL", bus.scl]];
        case "uart":
            return [["TX", bus.tx], ["RX", bus.rx]];
        case "ac_dimmer":
            return [["GATE", bus.gatePin], ["ZERO-CROSS", bus.zeroCrossPin]];
        default:
            return [[bus.kind.toUpperCase(), bus.pin]];
    }
}

function busParams(bus: BusIR): string {
    switch (bus.kind) {
        case "i2c":
            return `${bus.freqHz / 1000} kHz, stretch ${bus.clockStretchMs} ms`;
        case "gpio_in":
            return `pull ${bus.pull}, debounce ${bus.debounceMs} ms${bus.inverted ? ", active low" : ""}`;
        case "gpio_out":
            return `${bus.inverted ? "active low" : "active high"}${bus.openDrain ? ", open drain" : ""}, init ${bus.initialLevel}`;
        case "pwm":
            return `${bus.freqHz} Hz, ${bus.resolutionBits}-bit${bus.inverted ? ", inverted" : ""}`;
        case "adc":
            return `${bus.attenuationDb} dB`;
        case "uart":
            return `${bus.baud} ${bus.dataBits}${bus.parity[0].toUpperCase()}${bus.stopBits}`;
        case "rmt_tx":
            return `${bus.resolutionHz / 1e6} MHz ticks`;
        case "rmt_led":
            return `${bus.ledCount}× ${bus.chipset} ${bus.colorOrder}`;
        case "ac_dimmer": {
            const percent = (power: number) => `${+(power * 100).toFixed(1)}`;
            return [
                `power ${percent(bus.min)}–${percent(bus.max)} %`,
                `ramp ${bus.rampMs} ms`,
                bus.inverted && "active low",
                bus.zeroCrossPull !== "none" && `zero-cross pull ${bus.zeroCrossPull}`,
                bus.zeroOffsetUs && `zero offset ${bus.zeroOffsetUs} µs`,
                bus.startBoostMs && `start boost ${bus.startBoostMs} ms at ${percent(bus.startBoostPower)} %`,
            ]
                .filter(Boolean)
                .join(", ");
        }
    }
}

function lambdaSource(l: LambdaIR, ir: DeviceBuildIR): string {
    const ep = (id: number) => ir.endpoints.find(e => e.localId === id)?.slug ?? `#${id}`;
    const bus = (id: number) => {
        const b = ir.buses.find(x => x.id === id);
        return b ? `${b.kind} #${b.id}` : `bus #${id}`;
    };
    switch (l.sourceKind) {
        case "gpio_click":
            return `click on ${bus(l.sourceId)}`;
        case "matter_attr":
            return `${ep(l.sourceId)} attr ${hex(l.param)}`;
        case "timer_interval":
            return `every ${(l.param / 10).toLocaleString()} s`;
        case "uart_frame":
            return `frame on ${bus(l.sourceId)}`;
        case "driver_poll":
            return `driver poll ${l.param} s`;
    }
}

function clusterChip(slug: ClusterSlug, ep: EndpointIR) {
    const info = CLUSTERS[slug];
    const features = ep.features[slug] ?? [];
    return h(
        "span",
        { class: "chip cluster", title: `${info.matterName} ${hex(info.id)} → ${info.wrapper}()` },
        h("b", null, info.matterName),
        " ",
        h("span", { class: "dim" }, hex(info.id)),
        features.length ? h("span", { class: "features" }, ` [${features.join(", ")}]`) : null,
    );
}

function diagnosticsBlock(state: TopologyState) {
    const errors = state.diagnostics.filter(d => d.severity === "error");
    if (errors.length) {
        return h(
            "div",
            { class: "diag errors" },
            h("div", { class: "diag-title" }, `✗ ${errors.length} error${errors.length > 1 ? "s" : ""}`),
            h("ul", null, errors.map(d => h("li", null, d.line ? h("span", { class: "loc" }, `device.ts:${d.line}${d.column ? `:${d.column}` : ""} `) : null, d.message))),
        );
    }
    return null;
}

export function renderTopology(state: TopologyState): HTMLElement {
    const { ir, target } = state;
    const card = h("div", { class: "topology" });
    const errorBlock = diagnosticsBlock(state);
    if (!ir) {
        append(card, [errorBlock ?? h("div", { class: "empty" }, "Evaluating device.ts…")]);
        return card;
    }

    const board = Object.values(boards).find(b => b.id === ir.board);
    const radioOk = ir.radio === target.radio;
    const clusterSlugs = [...new Set(ir.endpoints.flatMap(e => e.clusters))];
    const used = new Map<number, string>();
    for (const bus of ir.buses) {
        for (const [role, pin] of busPins(bus)) {
            // AC dimmers share their zero-cross pin: list every bus on it
            used.set(pin, [used.get(pin), `${role} · ${bus.kind} #${bus.id}`].filter(Boolean).join("\n"));
        }
    }

    append(card, [
        h(
            "div",
            { class: "topo-head" },
            h("div", null, h("h2", null, ir.displayName), h("div", { class: "dim" }, `${board?.title ?? ir.board} · ${ir.radio}${ir.bridge ? " · bridge" : ""}`)),
            h(
                "div",
                { class: "badges" },
                errorBlock ? h("span", { class: "badge bad" }, "invalid") : h("span", { class: "badge ok", title: "@matter/model DeviceTypeConformance + ClusterVariance" }, "✓ Matter 1.6.1"),
                h("span", { class: `badge ${radioOk ? "ok" : "bad"}`, title: target.detail }, radioOk ? `✓ ${target.id}` : `radio ≠ ${target.id}`),
                state.evalMs !== undefined ? h("span", { class: "badge" }, `${state.evalMs.toFixed(0)} ms`) : null,
            ),
        ),
        errorBlock,
        !radioOk
            ? h("div", { class: "diag errors" }, `device.ts declares radio "${ir.radio}" but the ${target.id} SDK is ${target.radio}: change \`radio\` or pick another target.`)
            : null,
        state.warnings.length
            ? h("div", { class: "diag warnings" }, h("div", { class: "diag-title" }, `⚠ ${state.warnings.length} warning${state.warnings.length > 1 ? "s" : ""}`), h("ul", null, state.warnings.map(w => h("li", null, w))))
            : null,

        h("h3", null, `Endpoints (${ir.endpoints.length})`),
        h(
            "div",
            { class: "endpoints" },
            ir.endpoints.map(ep =>
                h(
                    "div",
                    { class: "endpoint" },
                    h("div", { class: "ep-head" }, h("span", { class: "ep-id" }, `#${ep.localId}`), h("b", null, ep.name), h("span", { class: "dim mono" }, ep.slug)),
                    h(
                        "div",
                        { class: "ep-type" },
                        h("span", { class: "chip devtype" }, `${ep.deviceTypeName} ${hex(ep.deviceTypeId)}`),
                        ep.outputBusId !== undefined ? h("span", { class: "chip" }, `drives bus #${ep.outputBusId}`) : null,
                    ),
                    h("div", { class: "ep-clusters" }, ep.clusters.map(slug => clusterChip(slug, ep))),
                ),
            ),
        ),

        h("h3", null, "Link-time cluster treeshaking"),
        h(
            "div",
            { class: "treeshake" },
            (Object.keys(CLUSTERS) as ClusterSlug[]).map(slug =>
                h("span", { class: `chip wrap ${clusterSlugs.includes(slug) ? "kept" : "dropped"}`, title: `${CLUSTERS[slug].matterName} ${hex(CLUSTERS[slug].id)}` }, CLUSTERS[slug].wrapper),
            ),
            h("div", { class: "dim small" }, `${clusterSlugs.length} of 12 cluster wrappers referenced by device_manifest.o; ld --gc-sections drops the rest.`),
        ),

        h("h3", null, `Buses (${ir.buses.length})`),
        ir.buses.length
            ? h(
                  "table",
                  { class: "grid" },
                  h("thead", null, h("tr", null, h("th", null, "id"), h("th", null, "kind"), h("th", null, "pins"), h("th", null, "config"))),
                  h(
                      "tbody",
                      null,
                      ir.buses.map(b =>
                          h(
                              "tr",
                              null,
                              h("td", null, `#${b.id}`),
                              h("td", null, b.kind),
                              h("td", { class: "mono" }, busPins(b).map(([r, p]) => `${r} GPIO${p}`).join(", ")),
                              h("td", { class: "dim" }, busParams(b)),
                          ),
                      ),
                  ),
              )
            : h("div", { class: "dim" }, "none"),

        board
            ? h(
                  "div",
                  { class: "pinmap" },
                  board.gpio.map(pin => {
                      const what = used.get(pin);
                      const strap = (board.strapping as Record<number, string>)[pin];
                      const shared = (board.shared as Record<number, string>)[pin];
                      const title = [`GPIO${pin}`, what, strap && `strapping: ${strap}`, shared && `on-board: ${shared}`].filter(Boolean).join("\n");
                      return h("span", { class: `pin ${what ? "used" : ""} ${strap ? "strap" : ""} ${shared ? "shared" : ""}`, title }, String(pin));
                  }),
              )
            : null,

        h("h3", null, `Routes & lambdas (${ir.lambdas.length})`),
        ir.lambdas.length
            ? h(
                  "table",
                  { class: "grid" },
                  h("thead", null, h("tr", null, h("th", null, "handler"), h("th", null, "trigger"), h("th", null, "env"))),
                  h(
                      "tbody",
                      null,
                      ir.lambdas.map(l =>
                          h(
                              "tr",
                              { title: l.source },
                              h("td", null, `#${l.handlerId}`),
                              h("td", null, lambdaSource(l, ir)),
                              h("td", { class: "mono dim" }, Object.keys(l.env).join(", ") || "—"),
                          ),
                      ),
                  ),
              )
            : h("div", { class: "dim" }, "none"),

        h("h3", null, `Device modules (${ir.deviceModules.length})`),
        ir.deviceModules.length
            ? h("ul", { class: "modules" }, ir.deviceModules.map(m => h("li", null, h("span", { class: "mono" }, m.specifier), h("span", { class: "dim mono" }, ` ${JSON.stringify(m.config)}`))))
            : h("div", { class: "dim" }, "none"),
    ]);
    return card;
}
