import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { boards, CLUSTERS, defineDevice, DEVICE_TYPES, MatterValidationError, validateMatterIR } from "../src/index.ts";
import type { EndpointIR } from "../src/ir.ts";
import { Matter } from "../src/validate.ts";

function endpoint(partial: Partial<EndpointIR> & Pick<EndpointIR, "deviceTypeId" | "deviceTypeName" | "clusters">): EndpointIR {
    return {
        localId: 1,
        slug: "ep",
        name: "ep",
        clusterIds: partial.clusters.map(slug => CLUSTERS[slug].id),
        features: {},
        ...partial,
    };
}

describe("@matter/model 1.6.1 validation", () => {
    it("accepts every dev.matter builder with its default features", () => {
        const ir = defineDevice({ name: "all-types", board: boards.esp32c6_devkit }, dev => {
            dev.matter.onOffLight({ id: "on-off" });
            dev.matter.dimmableLight({ id: "dimmable" });
            dev.matter.extendedColorLight({ id: "color", enhancedHue: true, colorLoop: true });
            dev.matter.temperatureSensor({ id: "temperature" });
            dev.matter.humiditySensor({ id: "humidity" });
            dev.matter.occupancySensor({ id: "occupancy", sensors: ["PassiveInfrared", "Radar"] });
            dev.matter.windowCovering({ id: "blinds", tilt: true });
            dev.matter.fan({ id: "fan", multiSpeed: true, auto: true });
            dev.matter.thermostat({ id: "thermostat", auto: true });
            dev.matter.doorLock({ id: "lock", pinCredential: true });
            dev.matter.electricalPowerSensor({ id: "power" });
            dev.matter.genericSwitch({ id: "switch", multiPress: true });
            dev.matter.genericSwitch({ id: "toggle", type: "latching" });
        });
        assert.equal(ir.endpoints.length, 13);
        assert.deepEqual(validateMatterIR(ir), []);
        assert.deepEqual(ir.endpoints[2].features.color_control, [
            "HueSaturation",
            "EnhancedHue",
            "ColorLoop",
            "Xy",
            "ColorTemperature",
        ]);
        assert.deepEqual(ir.endpoints[9].features.door_lock, ["PinCredential", "User"]);
    });

    it("rejects a DimmableLight whose OnOff cluster lacks the Lighting (LT) feature", () => {
        assert.throws(
            () =>
                defineDevice({ name: "bad-dimmer", board: boards.esp32c6_devkit }, dev => {
                    dev.matter.dimmableLight({ id: "dimmer", name: "Hall Dimmer", features: { on_off: [] } });
                }),
            (error: Error) => {
                assert.ok(error instanceof MatterValidationError);
                assert.deepEqual(error.issues, [
                    `endpoint "dimmer" (DimmableLight 0x0101): Mandatory feature LT of OnOff is missing — add "Lighting" to features.on_off`,
                ]);
                assert.match(error.message, /^Matter 1\.6\.1 validation failed:\n {2}- endpoint "dimmer"/);
                return true;
            },
        );
    });

    it("rejects a device type without its mandatory cluster", () => {
        const issues = validateMatterIR({
            endpoints: [endpoint({ deviceTypeId: 0x0101, deviceTypeName: "DimmableLight", clusters: ["on_off"], features: { on_off: ["Lighting"] } })],
        });
        assert.deepEqual(issues, [
            `endpoint "ep" (DimmableLight 0x0101): Mandatory server cluster LevelControl is missing — add the level_control cluster`,
        ]);
    });

    it("rejects illegal feature combinations, unknown and provisional features", () => {
        const color = (features: string[]) =>
            validateMatterIR({
                endpoints: [
                    endpoint({
                        deviceTypeId: 0x010d,
                        deviceTypeName: "ExtendedColorLight",
                        clusters: ["on_off", "level_control", "color_control"],
                        features: { on_off: ["Lighting"], level_control: ["OnOff", "Lighting"], color_control: features },
                    }),
                ],
            });
        assert.deepEqual(color(["EnhancedHue", "Xy", "ColorTemperature"]), [
            `endpoint "ep" (ExtendedColorLight 0x010d): ColorControl features [EnhancedHue, Xy, ColorTemperature] are an illegal combination (EnhancedHue requires HueSaturation); see features.color_control`,
        ]);
        assert.deepEqual(color(["Xy"]), [
            `endpoint "ep" (ExtendedColorLight 0x010d): Mandatory feature CT of ColorControl is missing — add "ColorTemperature" to features.color_control`,
        ]);
        assert.match(color(["Rainbow"])[0], /ColorControl has no feature "Rainbow"; features: HueSaturation \(HS\), EnhancedHue \(EHUE\)/);

        const thermostat = (features: string[]) =>
            validateMatterIR({
                endpoints: [endpoint({ deviceTypeId: 0x0301, deviceTypeName: "Thermostat", clusters: ["thermostat"], features: { thermostat: features } })],
            });
        assert.deepEqual(thermostat(["AutoMode", "Cooling"]), [
            `endpoint "ep" (Thermostat 0x0301): Thermostat features [AutoMode, Cooling] are an illegal combination (AutoMode requires Heating); see features.thermostat`,
        ]);
        assert.deepEqual(thermostat(["Heating", "Setback"]), [
            `endpoint "ep" (Thermostat 0x0301): Thermostat feature Setback (SB) is deprecated in Matter 1.6.1`,
        ]);
        assert.deepEqual(thermostat(["Heating", "Events"]), [
            `endpoint "ep" (Thermostat 0x0301): Thermostat feature Events (TEVT) is provisional in Matter 1.6.1 and cannot be certified`,
        ]);
    });

    it("rejects a GenericSwitch without a switch type and a device type that does not match its ID", () => {
        assert.throws(
            () =>
                defineDevice({ name: "bare-switch", board: boards.esp32c6_devkit }, dev => {
                    dev.matter.genericSwitch({ id: "s", features: { switch_cluster: [] } });
                }),
            /Switch features \[\] are an illegal combination \(needs at least one of LatchingSwitch, MomentarySwitch\)/,
        );
        assert.deepEqual(
            validateMatterIR({ endpoints: [endpoint({ deviceTypeId: 0x0100, deviceTypeName: "DimmableLight", clusters: ["on_off"], features: { on_off: ["Lighting"] } })] }),
            [`endpoint "ep" (DimmableLight 0x0100): device type 0x0100 is OnOffLight, not DimmableLight`],
        );
    });

    it("accepts duplicated device types (the firmware adds Descriptor TagList to them)", () => {
        const ir = defineDevice({ name: "twins", board: boards.esp32c6_devkit }, dev => {
            dev.matter.onOffLight({ id: "left" });
            dev.matter.onOffLight({ id: "right" });
        });
        assert.equal(ir.endpoints.length, 2);
    });

    it("keeps the cluster and device type catalogs in sync with the model", () => {
        for (const [slug, cluster] of Object.entries(CLUSTERS)) {
            const model = Matter.clusters(cluster.matterName);
            assert.equal(model?.id, cluster.id, `${slug} id`);
        }
        for (const [key, type] of Object.entries(DEVICE_TYPES)) {
            assert.equal(Matter.deviceTypes(type.id)?.name, type.name, `${key} device type`);
        }
    });
});
