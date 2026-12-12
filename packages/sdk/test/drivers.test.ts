import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { irAc } from "@matterforge/driver-ir-ac";
import irAcMain, {
    daikinChecksum,
    daikinPulses,
    daikinState,
    decodeNec,
    MODE_COOL,
    MODE_HEAT,
    necPulses,
} from "@matterforge/driver-ir-ac/device";
import { sht4x } from "@matterforge/driver-sht4x";
import sht4xMain, { crc8, parseMeasurement } from "@matterforge/driver-sht4x/device";
import { boards, defineDevice } from "../src/index.ts";
import { createMockMf, simulate } from "../src/sim.ts";

describe("sht4x.device.ts", () => {
    it("computes the datasheet CRC-8 example (0xBEEF → 0x92)", () => {
        assert.equal(crc8([0xbe, 0xef], 0, 2), 0x92);
    });

    it("converts a measurement and rejects corrupted words", () => {
        const reading = parseMeasurement([0x66, 0x66, 0x93, 0x80, 0x00, 0xa2]);
        assert.ok(Math.abs(reading.celsius - 25) < 1e-9);
        assert.ok(Math.abs(reading.humidity - 56.501) < 1e-3);
        assert.throws(() => parseMeasurement([0x66, 0x67, 0x93, 0x80, 0x00, 0xa2]), /temperature CRC mismatch/);
        assert.throws(() => parseMeasurement([0x66, 0x66, 0x93, 0x80, 0x01, 0xa2]), /humidity CRC mismatch/);
        assert.equal(parseMeasurement([0xff, 0xff, crc8([0xff, 0xff], 0, 2), 0xff, 0xff, crc8([0xff, 0xff], 0, 2)]).humidity, 100);
    });

    it("measures with 0xFD, waits, reads 6 bytes and publishes", () => {
        const ir = defineDevice({ name: "sht", board: boards.esp32c6_devkit }, dev => {
            dev.use(sht4x({ bus: dev.i2c({ sda: 6, scl: 7 }), pollIntervalMs: 2000 }));
        });
        const mf = createMockMf();
        const commands: number[] = [];
        mf.i2c = (_bus, addr, tx, rxLen) => {
            assert.equal(addr, 0x44);
            if (tx.length) {
                commands.push(tx[0]);
            }
            return new Uint8Array(rxLen ? [0x66, 0x66, 0x93, 0x80, 0x00, 0xa2] : []);
        };
        const sim = simulate(ir, { mf, modules: { "@matterforge/driver-sht4x/device": sht4xMain } });
        sim.advance(50);
        assert.deepEqual(commands, [0x94, 0x89, 0xfd]);
        assert.deepEqual(
            mf.calls.filter(c => c.fn === "matterSet").map(c => c.args),
            [
                [1, 0x0402, 0x0000, 2500],
                [2, 0x0405, 0x0000, 5650],
            ],
        );
    });
});

describe("ir-ac.device.ts", () => {
    it("encodes NEC frames that decode back with the inverse bytes", () => {
        const pulses = necPulses(0x10, 0x5a);
        assert.equal(pulses.length, 67);
        assert.deepEqual(Array.from(pulses.slice(0, 4)), [9000, -4500, 560, -560]); // leader, address bit 0 = 0
        assert.deepEqual(decodeNec(pulses), [0x10, 0x5a]);
    });

    it("builds the Daikin state with per-frame checksums", () => {
        const state = daikinState(MODE_COOL, 22);
        assert.deepEqual(Array.from(state.slice(0, 8)), [0x11, 0xda, 0x27, 0x00, 0xc5, 0x00, 0x00, 0xd7]);
        assert.deepEqual(Array.from(state.slice(8, 16)), [0x11, 0xda, 0x27, 0x00, 0x42, 0x00, 0x00, 0x54]);
        assert.equal(state[21], 0x39); // cool, power on
        assert.equal(state[22], 44); // 22 °C
        assert.equal(state[34], daikinChecksum(state, 16, 34));
        // 5-bit leader + footer (12), two 8-byte frames (2 + 128 + 2 each), 19-byte frame (2 + 304 + 1)
        assert.equal(daikinPulses(state).length, 12 + 132 + 132 + 307);
    });

    it("sends the Thermostat state when Matter writes the mode or a setpoint", () => {
        const ir = defineDevice({ name: "ac", board: boards.esp32c6_devkit }, dev => {
            const room = dev.matter.temperatureSensor({ id: "room" });
            dev.use(
                irAc({
                    pin: 4,
                    protocol: "nec",
                    nec: { address: 0x10, off: 0x00, cool: 0x01, heat: 0x02, tempBase: 0x40 },
                    roomTemperature: room,
                }),
            );
        });
        assert.deepEqual(
            ir.lambdas.map(l => [l.sourceKind, l.sourceId, l.param]),
            [
                ["matter_attr", 2, 0x001c],
                ["matter_attr", 2, 0x0011],
                ["matter_attr", 2, 0x0012],
                ["matter_attr", 1, 0x0000],
            ],
        );
        const sim = simulate(ir, { modules: { "@matterforge/driver-ir-ac/device": irAcMain } });
        sim.setAttribute(2, 0x0201, 0x0012, 2150);
        sim.setAttribute(2, 0x0201, 0x001c, MODE_HEAT);
        sim.advance(300);
        const sent = sim.mf.calls.filter(c => c.fn === "rmtTxPulses").map(c => decodeNec(c.args[1] as number[]));
        assert.deepEqual(sent, [
            [0x10, 0x02], // heat
            [0x10, 0x40 + 22 - 16], // 21.5 °C rounds to 22 °C
        ], "both writes coalesce into one transmission");

        sim.setAttribute(1, 0x0402, 0x0000, 2345);
        assert.equal(sim.mf.matterGet(2, 0x0201, 0x0000), 2345, "room temperature feeds LocalTemperature");
    });
});
