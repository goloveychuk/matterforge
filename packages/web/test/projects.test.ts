import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { test } from "node:test";
import { OpenProject, projectName, type ProjectSource } from "../src/projects.ts";
import { sha256Js } from "../src/util/sha256.ts";

/** A file that others change too, and an editor. */
function setup(keepMine = true) {
    const file = { source: "a", revision: 1 };
    const describe = (): ProjectSource => ({ name: "lamp", source: file.source, revision: String(file.revision), target: null });
    const editor = { source: "", state: "", asked: 0 };
    const project = new OpenProject(
        {
            read: async () => describe(),
            write: async (_, source, revision) => {
                if (revision !== String(file.revision)) {
                    return { conflict: describe() };
                }
                file.source = source;
                file.revision++;
                return { revision: String(file.revision) };
            },
        },
        describe(),
        {
            getSource: () => editor.source,
            setSource: source => void (editor.source = source),
            keepMine: () => (editor.asked++, keepMine),
            state: text => void (editor.state = text),
        },
    );
    const type = (source: string) => {
        editor.source = source;
        project.edited();
    };
    const elsewhere = (source: string) => {
        file.source = source;
        file.revision++;
    };
    return { file, editor, project, type, elsewhere };
}

const settle = () => new Promise(resolve => setImmediate(resolve));

test("edits are saved, and edits from elsewhere are loaded", async t => {
    t.mock.timers.enable({ apis: ["setTimeout"] });
    const { file, editor, project, type, elsewhere } = setup();
    type("b");
    t.mock.timers.tick(600);
    await settle();
    assert.equal(file.source, "b");
    assert.equal(editor.state, "saved");

    elsewhere("c");
    t.mock.timers.tick(3000);
    await settle();
    assert.equal(editor.source, "c");
    assert.equal(editor.asked, 0);

    type("d");
    await project.close();
    assert.equal(file.source, "d", "closing does not lose the last edit");
});

test("with edits on both sides, the user decides", async t => {
    t.mock.timers.enable({ apis: ["setTimeout"] });
    const mine = setup(true);
    mine.elsewhere("theirs");
    mine.type("mine");
    await mine.project.flush();
    assert.deepEqual([mine.file.source, mine.editor.source, mine.editor.asked], ["mine", "mine", 1]);

    const theirs = setup(false);
    theirs.elsewhere("theirs");
    theirs.type("mine");
    await theirs.project.flush();
    assert.deepEqual([theirs.file.source, theirs.editor.source, theirs.editor.asked], ["theirs", "theirs", 1]);
});

test("names of devices become names of folders", () => {
    assert.equal(projectName("Küche Lamp #2"), "kuche-lamp-2");
    assert.equal(projectName("../.."), "");
});

test("SHA-256 without WebCrypto", () => {
    for (const length of [0, 1, 55, 56, 63, 64, 65, 1000]) {
        const data = Uint8Array.from({ length: length + 3 }, (_, i) => i * 7).subarray(3);
        assert.equal(Buffer.from(sha256Js(data)).toString("hex"), createHash("sha256").update(data).digest("hex"), `${length} bytes`);
    }
});
