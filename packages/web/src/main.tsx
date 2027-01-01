import { useEffect } from "react";
import { createRoot } from "react-dom/client";
import { onServer } from "./app/session.ts";
import { useStore } from "./app/store.ts";
import { dismiss, log, openList, ui } from "./app/ui.ts";
import { openProject } from "./app/workspace.ts";
import { ed25519Supported } from "./storage/keys.ts";
import { Device } from "./ui/device.tsx";
import { Home } from "./ui/home.tsx";
import { Button, Dialog, IconButton } from "./ui/parts.tsx";

function Questions() {
    const question = useStore(ui, s => s.question);
    return (
        question && (
            <Dialog key={question.title} title={question.title} onClose={() => question.answer(false)}>
                <p className="question">{question.text}</p>
                <footer>
                    <Button onClick={() => question.answer(false)}>{question.no ?? "Cancel"}</Button>
                    <Button kind={question.danger ? "danger" : "primary"} onClick={() => question.answer(true)}>
                        {question.yes}
                    </Button>
                </footer>
            </Dialog>
        )
    );
}

function Toasts() {
    const toasts = useStore(ui, s => s.toasts);
    return (
        <div className="toasts" role="status">
            {toasts.map(({ id, text, level, action }) => (
                <div key={id} className={`toast ${level}`}>
                    <span>{text}</span>
                    {action && (
                        <Button
                            kind="quiet"
                            onClick={() => {
                                dismiss(id);
                                action.run();
                            }}
                        >
                            {action.label}
                        </Button>
                    )}
                    <IconButton icon="close" label="Dismiss" onClick={() => dismiss(id)} />
                </div>
            ))}
        </div>
    );
}

function App() {
    const project = useStore(ui, s => s.route.project);
    useEffect(() => {
        if (project) {
            void openProject(project).then(ok => ok || ui.get().route.project !== project || openList());
        }
    }, [project]);
    return (
        <>
            {project ? <Device name={project} /> : <Home />}
            <Toasts />
            <Questions />
        </>
    );
}

/** The keyboard of a phone: an iPhone lays it over the page, and everywhere it leaves little room. */
function watchKeyboard(viewport: VisualViewport) {
    let full = { width: 0, height: 0 };
    const look = () => {
        if (viewport.scale > 1.01) {
            return; // zoomed in
        }
        full = { width: viewport.width, height: viewport.width === full.width ? Math.max(full.height, viewport.height) : viewport.height };
        const open = matchMedia("(pointer: coarse)").matches && viewport.height < full.height - 150;
        document.documentElement.classList.toggle("keyboard", open);
        document.documentElement.style.setProperty("--visible-height", open ? `${viewport.height}px` : null);
        if (open) {
            window.scrollTo(0, 0);
        }
    };
    viewport.addEventListener("resize", look);
    look();
}
if (window.visualViewport) {
    watchKeyboard(window.visualViewport);
}

createRoot(document.getElementById("root")!).render(<App />);

void ed25519Supported().then(ok => {
    if (!ok && !onServer) {
        log("This browser's WebCrypto has no Ed25519: signing keys cannot be made here (Chrome 137+, Firefox 129+, Safari 17+).", "error");
    }
});
