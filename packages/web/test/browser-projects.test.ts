import assert from "node:assert/strict";
import { test } from "node:test";
import { BrowserProjects } from "../src/browser-projects.ts";
import { readConfig } from "../src/device-config.ts";

function storage(entries: Record<string, string> = {}) {
    const items = new Map(Object.entries(entries));
    return {
        items,
        get length() {
            return items.size;
        },
        key: (i: number) => [...items.keys()][i] ?? null,
        getItem: (key: string) => items.get(key) ?? null,
        setItem: (key: string, value: string) => void items.set(key, value),
        removeItem: (key: string) => void items.delete(key),
    } as unknown as Storage & { items: Map<string, string> };
}

test("another tab's change is a conflict, and not lost", async () => {
    const shared = storage();
    const [here, there] = [new BrowserProjects(shared, []), new BrowserProjects(shared, [])];
    const { revision } = await here.create("lamp", "1");
    await assert.rejects(there.create("lamp", "x"), /already/);
    await there.write("lamp", "theirs", revision);
    const answer = await here.write("lamp", "mine", revision);
    assert.equal(answer.conflict?.source, "theirs");
    assert.equal((await here.read("lamp")).source, "theirs");
    await here.remove("lamp");
    await assert.rejects(there.read("lamp"), /no device "lamp"/);
});

test("a board runs one project", async () => {
    const projects = new BrowserProjects(storage(), []);
    await projects.create("a", "");
    await projects.create("b", "");
    await projects.link("a", 7);
    await projects.link("b", 7);
    assert.deepEqual((await projects.list()).map(p => p.nodes), [[], [7]]);
});

test("edited templates of older versions become projects once", async () => {
    const thread = 'defineDevice({ name: "Mine", board: boards.esp32c6_devkit, radio: "thread" }, dev => {});';
    const old = storage({
        "matterforge.source.smart-plug": thread,
        "matterforge.source.climate-sensor": thread,
        "matterforge.source.living-room": "not edited",
        "matterforge.template": "smart-plug",
        "matterforge.target": "esp32c6-thread-mtd",
        "matterforge.lanHost": "10.0.0.2",
    });
    const open = () => new BrowserProjects(old, ["living-room", "smart-plug", "climate-sensor", "thread-temp"].map(id => ({ id, source: "not edited" })));
    assert.deepEqual(
        (await open().list()).map(p => [p.name, readConfig(p.source).radio]),
        [
            ["climate-sensor", "thread"],
            ["smart-plug", "thread-mtd"],
        ],
    );
    assert.deepEqual([...old.items.keys()].sort(), ["matterforge.lanHost", "matterforge.project.climate-sensor", "matterforge.project.smart-plug"]);

    // A tab with the old version, still open
    old.setItem("matterforge.source.climate-sensor", "edited there");
    assert.deepEqual((await open().list()).map(p => p.name), ["climate-sensor", "climate-sensor-2", "smart-plug"]);
});
