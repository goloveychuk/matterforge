import assert from "node:assert/strict";
import { test } from "node:test";
import { BrowserProjects } from "../src/browser-projects.ts";

function storage() {
    const items = new Map<string, string>();
    return {
        get length() {
            return items.size;
        },
        key: (i: number) => [...items.keys()][i] ?? null,
        getItem: (key: string) => items.get(key) ?? null,
        setItem: (key: string, value: string) => void items.set(key, value),
        removeItem: (key: string) => void items.delete(key),
    } as unknown as Storage;
}

test("another tab's change is a conflict, and not lost", async () => {
    const shared = storage();
    const [here, there] = [new BrowserProjects(shared), new BrowserProjects(shared)];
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
    const projects = new BrowserProjects(storage());
    await projects.create("a", "");
    await projects.create("b", "");
    await projects.link("a", 7);
    await projects.link("b", 7);
    assert.deepEqual((await projects.list()).map(p => p.nodes), [[], [7]]);
});
