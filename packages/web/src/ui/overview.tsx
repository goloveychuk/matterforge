/** What device.ts makes: the device that Matter apps see, how to wire it, and what it does by itself. */

import type { BusIR, DeviceBuildIR, EndpointIR, LambdaIR } from "@matterforge/sdk";
// Plain data modules only: importing the SDK entry here would pull the @matter/model bundle into the main thread
import { boards } from "../../../sdk/src/boards.ts";
import { CLUSTERS, type ClusterSlug } from "../../../sdk/src/clusters.ts";
import { useStore } from "../app/store.ts";
import { workspace } from "../app/workspace.ts";
import { chipLabel, RADIOS } from "../targets.ts";
import { hex } from "../util/format.ts";
import { Badge, Details, Notice, Section } from "./parts.tsx";

const BUS_NAMES: Record<BusIR["kind"], string> = {
    gpio_in: "Input",
    gpio_out: "Output",
    i2c: "I²C",
    pwm: "PWM",
    adc: "Analog input",
    uart: "UART",
    rmt_tx: "Pulses",
    rmt_led: "LED strip",
    ac_dimmer: "AC dimmer",
};

function busPins(bus: BusIR): [string, number][] {
    switch (bus.kind) {
        case "i2c":
            return [["SDA", bus.sda], ["SCL", bus.scl]];
        case "uart":
            return [["TX", bus.tx], ["RX", bus.rx]];
        case "ac_dimmer":
            return [["gate", bus.gatePin], ["zero-cross", bus.zeroCrossPin]];
        default:
            return [["", bus.pin]];
    }
}

function busParams(bus: BusIR): string {
    switch (bus.kind) {
        case "i2c":
            return `${bus.freqHz / 1000} kHz, stretch ${bus.clockStretchMs} ms`;
        case "gpio_in":
            return `pull ${bus.pull}, debounce ${bus.debounceMs} ms${bus.inverted ? ", active low" : ""}`;
        case "gpio_out":
            return `${bus.inverted ? "active low" : "active high"}${bus.openDrain ? ", open drain" : ""}, starts ${bus.initialLevel ? "high" : "low"}`;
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

function trigger(l: LambdaIR, ir: DeviceBuildIR): string {
    const bus = (id: number) => {
        const b = ir.buses.find(x => x.id === id);
        return b ? `${BUS_NAMES[b.kind]} on ${busPins(b).map(([, pin]) => `GPIO${pin}`).join(", ")}` : `bus #${id}`;
    };
    switch (l.sourceKind) {
        case "gpio_click":
            return `Click: ${bus(l.sourceId)}`;
        case "matter_attr":
            return `${ir.endpoints.find(e => e.localId === l.sourceId)?.name ?? `#${l.sourceId}`} changes (attribute ${hex(l.param)})`;
        case "timer_interval":
            return `Every ${(l.param / 10).toLocaleString()} s`;
        case "uart_frame":
            return `Frame: ${bus(l.sourceId)}`;
        case "driver_poll":
            return `Driver, every ${l.param} s`;
    }
}

function Endpoint({ endpoint }: { endpoint: EndpointIR }) {
    return (
        <li>
            <b>{endpoint.name}</b>
            <span className="dim">{endpoint.deviceTypeName.replace(/(?<=[a-z])(?=[A-Z])/g, " ")}</span>
            <div className="chips">
                {endpoint.clusters.map(slug => (
                    <span key={slug} title={`${CLUSTERS[slug].matterName} ${hex(CLUSTERS[slug].id)}`}>
                        {CLUSTERS[slug].matterName}
                        {endpoint.features[slug]?.length ? <small> {endpoint.features[slug].join(", ")}</small> : null}
                    </span>
                ))}
            </div>
        </li>
    );
}

/** A table to have next to the breadboard. */
function Wiring({ ir }: { ir: DeviceBuildIR }) {
    const board = Object.values(boards).find(b => b.id === ir.board);
    const notes = (pin: number) => [(board?.strapping as Record<number, string>)[pin], (board?.shared as Record<number, string>)[pin]].filter(Boolean).join(", ");
    const pins = ir.buses.flatMap(bus => busPins(bus).map(([role, pin]) => ({ bus, role, pin })));
    const free = board?.gpio.filter(pin => !pins.some(p => p.pin === pin)) ?? [];
    return (
        <>
            <ul className="wiring">
                {pins.map(({ bus, role, pin }) => (
                    <li key={`${bus.id} ${role}`}>
                        <span className="pad">{pin}</span>
                        <div>
                            {BUS_NAMES[bus.kind]} {role}
                            <div className="dim small">{busParams(bus)}</div>
                            {board && notes(pin) && <div className="small warn-text">Also {notes(pin)}</div>}
                        </div>
                    </li>
                ))}
            </ul>
            {free.length > 0 && (
                <div className="free-pins">
                    <span className="dim small">Free</span>
                    {free.map(pin => (
                        <span key={pin} className={`pad ${notes(pin) ? "shared" : ""}`} title={`GPIO${pin}${notes(pin) ? `: ${notes(pin)}` : ""}`}>
                            {pin}
                        </span>
                    ))}
                </div>
            )}
        </>
    );
}

export function Overview() {
    const ir = useStore(workspace, s => s.ir);
    const diagnostics = useStore(workspace, s => s.diagnostics);
    const warnings = useStore(workspace, s => s.warnings);
    const evalMs = useStore(workspace, s => s.evalMs);
    if (!ir) {
        return diagnostics.length ? <Notice level="error">device.ts has an error. Once it is fixed, this shows the device.</Notice> : <p className="dim">Reading device.ts…</p>;
    }
    const used = new Set(ir.endpoints.flatMap(e => e.clusters));
    return (
        <>
            <div className="device-head">
                <h2>{ir.displayName}</h2>
                <p className="dim">
                    {Object.values(boards).find(b => b.id === ir.board)?.title ?? chipLabel(ir.board)}, {RADIOS[ir.radio].label}
                    {ir.bridge && ", bridge"}
                </p>
                <Badge kind="ok" title="Checked with @matter/model: device types and cluster features">
                    Matter 1.6.1
                </Badge>
            </div>
            {warnings.map(text => (
                <Notice key={text} level="warn">
                    {text}
                </Notice>
            ))}
            <Section title="In Matter apps">
                <ul className="endpoints">
                    {ir.endpoints.map(ep => (
                        <Endpoint key={ep.localId} endpoint={ep} />
                    ))}
                </ul>
            </Section>
            <Section title="Wiring">{ir.buses.length ? <Wiring ir={ir} /> : <p className="dim">No pins are used.</p>}</Section>
            <Section title="On its own">
                {ir.lambdas.length ? (
                    <ul className="automations">
                        {ir.lambdas.map(l => (
                            <li key={l.handlerId} title={l.source}>
                                {trigger(l, ir)}
                                <div className="dim small mono">{Object.keys(l.env).join(", ")}</div>
                            </li>
                        ))}
                    </ul>
                ) : (
                    <p className="dim">No automations.</p>
                )}
            </Section>
            <Details title="Under the hood">
                <p className="small">
                    {used.size} of {Object.keys(CLUSTERS).length} cluster wrappers are linked, the others are left out of the firmware:
                </p>
                <div className="chips">
                    {(Object.keys(CLUSTERS) as ClusterSlug[]).map(slug => (
                        <span key={slug} className={used.has(slug) ? "on" : "off"}>
                            {CLUSTERS[slug].wrapper}
                        </span>
                    ))}
                </div>
                {ir.deviceModules.map(m => (
                    <p key={m.id} className="small mono">
                        {m.specifier} <span className="dim">{JSON.stringify(m.config)}</span>
                    </p>
                ))}
                {evalMs !== undefined && <p className="dim small">device.ts ran in {evalMs.toFixed(0)} ms</p>}
            </Details>
        </>
    );
}
