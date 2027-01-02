import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { adoptTarget, findBoard, readConfig, writeConfig } from "../src/device-config.ts";

const device = (meta: string) => `import { boards, defineDevice } from "@matterforge/sdk";\nexport default defineDevice({${meta}}, dev => {\n    dev.gpioOut({ pin: 1, label: "board: boards.x, radio" });\n});\n`;

test("reads the config, with the first radio of the board if there is none", () => {
    assert.deepEqual(readConfig(device(' name: "A } \\"B\\"", board: boards.esp32c6_devkit, radio: "thread" ')), { name: 'A } "B"', board: "esp32c6_devkit", radio: "thread" });
    assert.deepEqual(readConfig(device('\n  board: boards.esp32h2_devkit,\n  name: "h2",\n')), { name: "h2", board: "esp32h2_devkit", radio: "thread" });
    assert.deepEqual(readConfig(device(" name: NAME, board: boards.toString ")), { name: undefined, board: undefined, radio: undefined });
    assert.deepEqual(readConfig("half a fi"), { name: undefined, board: undefined, radio: undefined });
});

test("changes only what is asked for, and nothing outside of the first argument", () => {
    const before = device(' name: "lamp", board: boards.esp32c6_devkit, radio: "wifi", bridge: false ');
    assert.equal(
        writeConfig(before, { name: 'K$& "1"', board: "esp32h2_devkit", radio: "thread-mtd" }),
        device(' name: "K$& \\"1\\"", board: boards.esp32h2_devkit, radio: "thread-mtd", bridge: false '),
    );
    assert.equal(writeConfig(before, {}), before);
});

test("finds the board in the config, and not elsewhere in the text", () => {
    assert.deepEqual(findBoard(device(' name: "lamp", board: boards.esp32c6_devkit ')), { line: 2, column: 45 });
    assert.deepEqual(findBoard(device('\n    name: "h2",\n    board: boards.esp32h2_devkit,\n')), { line: 4, column: 5 });
    assert.equal(findBoard("defineDevice(meta, setup)"), undefined);
});

test("adds a radio that was left out, and gives up on a config that is not written out", () => {
    assert.equal(writeConfig(device(' name: "h2", board: boards.esp32h2_devkit '), { radio: "thread-mtd" }), device(' name: "h2", board: boards.esp32h2_devkit, radio: "thread-mtd" '));
    assert.equal(writeConfig(device(' name: "x", board: myBoard '), { board: "esp32c6_devkit" }), undefined);
    assert.equal(writeConfig(device(' name: "x", board: boards.esp32c6_devkit, radio: RADIO '), { radio: "wifi" }), undefined);
    assert.equal(writeConfig("defineDevice(meta, setup)", { radio: "wifi" }), undefined);
});

test("a battery device whose target was picked next to the editor stays one", () => {
    const thread = device(' name: "t", board: boards.esp32c6_devkit, radio: "thread" ');
    assert.equal(readConfig(adoptTarget(thread, "esp32c6-thread-mtd-debug")).radio, "thread-mtd");
    assert.equal(adoptTarget(thread, "esp32c6-thread"), thread);
    assert.equal(adoptTarget(thread, null), thread);
    const wifi = device(' name: "w", board: boards.esp32c6_devkit, radio: "wifi" ');
    assert.equal(adoptTarget(wifi, "esp32c6-thread-mtd"), wifi);
});

test("every template has a config that the page can read and change", () => {
    for (const id of ["../../../examples/living-room/device.ts", ...["smart-plug", "climate-sensor", "thread-temp-sensor"].map(name => `../src/templates/${name}.ts`)]) {
        const source = readFileSync(new URL(id, import.meta.url), "utf8");
        const config = readConfig(source);
        assert.ok(config.name && config.board && config.radio, id);
        assert.deepEqual(readConfig(writeConfig(source, { name: "New", radio: "thread" }) ?? ""), { ...config, name: "New", radio: "thread" });
    }
});
