/** CodeMirror 6 TypeScript editor with live diagnostics from the DSL evaluator. */

import { autocompletion, closeBrackets, closeBracketsKeymap, completionKeymap } from "@codemirror/autocomplete";
import { defaultKeymap, history, historyKeymap, indentWithTab } from "@codemirror/commands";
import { javascript } from "@codemirror/lang-javascript";
import { bracketMatching, defaultHighlightStyle, foldGutter, foldKeymap, indentOnInput, indentUnit, syntaxHighlighting } from "@codemirror/language";
import { lintGutter, setDiagnostics, type Diagnostic as CmDiagnostic } from "@codemirror/lint";
import { highlightSelectionMatches, searchKeymap } from "@codemirror/search";
import { Compartment, EditorState, type Extension } from "@codemirror/state";
import { oneDarkHighlightStyle } from "@codemirror/theme-one-dark";
import {
    crosshairCursor,
    drawSelection,
    EditorView,
    highlightActiveLine,
    highlightActiveLineGutter,
    keymap,
    lineNumbers,
    rectangularSelection,
} from "@codemirror/view";
import type { Diagnostic } from "../dsl/evaluate.ts";

export interface DeviceEditor {
    view: EditorView;
    getSource(): string;
    /** In one step, which undo takes back. */
    setSource(source: string): void;
    /** Another file, with no history. */
    open(source: string): void;
    goTo(line: number, column?: number): void;
    showDiagnostics(diagnostics: readonly Diagnostic[], warnings: readonly string[]): void;
}

const dark = matchMedia("(prefers-color-scheme: dark)");
/** The layout of styles.css for phones. */
const narrow = matchMedia("(max-width: 899px)");

const colors = (): Extension =>
    dark.matches ? [EditorView.theme({}, { dark: true }), syntaxHighlighting(oneDarkHighlightStyle)] : syntaxHighlighting(defaultHighlightStyle);
const width = (): Extension => (narrow.matches ? EditorView.lineWrapping : [foldGutter(), highlightActiveLineGutter()]);

const theme = EditorView.theme({
    "&": { height: "100%", color: "var(--ink)", backgroundColor: "var(--surface)" },
    "&.cm-focused": { outline: "none" },
    ".cm-scroller": { fontFamily: "var(--mono)", lineHeight: "1.6" },
    ".cm-gutters": { color: "var(--dim)", backgroundColor: "var(--surface)", border: "none" },
    ".cm-activeLine, .cm-activeLineGutter": { backgroundColor: "var(--hover)" },
    ".cm-cursor": { borderLeftColor: "var(--accent)", borderLeftWidth: "2px" },
    "&.cm-focused > .cm-scroller > .cm-selectionLayer .cm-selectionBackground, .cm-selectionBackground": { backgroundColor: "var(--selection)" },
    ".cm-panels, .cm-tooltip": { color: "var(--ink)", backgroundColor: "var(--raised)", border: "1px solid var(--line)" },
});

export function createEditor(onChange: () => void, onBuild: () => void): DeviceEditor {
    const colorsNow = new Compartment();
    const widthNow = new Compartment();
    const state = (doc: string) =>
        EditorState.create({
            doc,
            extensions: [
                lineNumbers(),
                lintGutter(),
                widthNow.of(width()),
                history(),
                drawSelection(),
                indentOnInput(),
                indentUnit.of("    "),
                bracketMatching(),
                closeBrackets(),
                autocompletion(),
                rectangularSelection(),
                crosshairCursor(),
                highlightActiveLine(),
                highlightSelectionMatches(),
                javascript({ typescript: true }),
                colorsNow.of(colors()),
                theme,
                EditorView.contentAttributes.of({ "aria-label": "device.ts", autocapitalize: "off", autocorrect: "off", spellcheck: "false" }),
                keymap.of([
                    { key: "Mod-Enter", run: () => (onBuild(), true) },
                    { key: "Mod-s", run: () => (onBuild(), true), preventDefault: true },
                    ...closeBracketsKeymap,
                    ...defaultKeymap,
                    ...searchKeymap,
                    ...historyKeymap,
                    ...foldKeymap,
                    ...completionKeymap,
                    indentWithTab,
                ]),
                EditorView.updateListener.of(update => {
                    if (update.docChanged) {
                        onChange();
                    }
                }),
            ],
        });
    const view = new EditorView({ state: state("") });
    dark.addEventListener("change", () => view.dispatch({ effects: colorsNow.reconfigure(colors()) }));
    narrow.addEventListener("change", () => view.dispatch({ effects: widthNow.reconfigure(width()) }));

    const position = (line: number | undefined, column: number | undefined) => {
        const doc = view.state.doc;
        if (!line || line < 1 || line > doc.lines) {
            return { from: 0, to: Math.min(doc.length, doc.line(1).to) };
        }
        const l = doc.line(line);
        const from = Math.min(l.to, l.from + Math.max(0, (column ?? 1) - 1));
        return { from, to: l.to };
    };

    // "device.ts:12:5" call sites inside SDK warnings
    const warningPosition = (text: string) => {
        const m = /device\.ts:(\d+):(\d+)/.exec(text);
        return m ? position(Number(m[1]), Number(m[2])) : undefined;
    };

    return {
        view,
        getSource: () => view.state.doc.toString(),
        setSource(source) {
            if (source !== view.state.doc.toString()) {
                view.dispatch({ changes: { from: 0, to: view.state.doc.length, insert: source } });
            }
        },
        open: source => view.setState(state(source)),
        goTo(line, column) {
            view.dispatch({ selection: { anchor: position(line, column).from }, effects: EditorView.scrollIntoView(position(line, column).from, { y: "center" }) });
            view.focus();
        },
        showDiagnostics(diagnostics, warnings) {
            const out: CmDiagnostic[] = diagnostics.map(d => ({ ...position(d.line, d.column), severity: d.severity, message: d.message, source: "MatterForge" }));
            for (const w of warnings) {
                const at = warningPosition(w);
                if (at) {
                    out.push({ ...at, severity: "warning", message: w, source: "MatterForge" });
                }
            }
            view.dispatch(setDiagnostics(view.state, out));
        },
    };
}
