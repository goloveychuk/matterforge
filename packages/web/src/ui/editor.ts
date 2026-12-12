/** CodeMirror 6 TypeScript editor with live diagnostics from the DSL evaluator. */

import { autocompletion, closeBrackets, closeBracketsKeymap, completionKeymap } from "@codemirror/autocomplete";
import { defaultKeymap, history, historyKeymap, indentWithTab } from "@codemirror/commands";
import { javascript } from "@codemirror/lang-javascript";
import { bracketMatching, foldGutter, foldKeymap, indentOnInput, indentUnit } from "@codemirror/language";
import { lintGutter, setDiagnostics, type Diagnostic as CmDiagnostic } from "@codemirror/lint";
import { highlightSelectionMatches, searchKeymap } from "@codemirror/search";
import { EditorState } from "@codemirror/state";
import { oneDark } from "@codemirror/theme-one-dark";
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
    setSource(source: string): void;
    showDiagnostics(diagnostics: readonly Diagnostic[], warnings: readonly string[]): void;
}

export function createEditor(parent: HTMLElement, onChange: (source: string) => void, onBuild: () => void): DeviceEditor {
    const view = new EditorView({
        parent,
        state: EditorState.create({
            doc: "",
            extensions: [
                lineNumbers(),
                highlightActiveLineGutter(),
                foldGutter(),
                lintGutter(),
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
                oneDark,
                EditorView.theme({ "&": { height: "100%" }, ".cm-scroller": { fontFamily: "var(--mono)" } }),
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
                        onChange(update.state.doc.toString());
                    }
                }),
            ],
        }),
    });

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
            view.dispatch({ changes: { from: 0, to: view.state.doc.length, insert: source } });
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
