/** The pieces that every screen is made of. */

import { useEffect, useId, useRef, useState, type ComponentProps, type ReactNode } from "react";
import { notify, notifyError } from "../app/ui.ts";
import { copyText } from "../util/clipboard.ts";
import { renderQrSvg } from "../util/matter-qr.ts";

const dot = (x: number, y: number) => `M${x - 2} ${y}a2 2 0 1 0 4 0a2 2 0 1 0-4 0`;

const ICONS = {
    menu: "M4 6h16M4 12h16M4 18h16",
    back: "M15 5l-7 7 7 7",
    more: "M12 5h.01M12 12h.01M12 19h.01",
    plus: "M12 5v14M5 12h14",
    close: "M6 6l12 12M18 6L6 18",
    chevron: "M9 6l6 6-6 6",
    copy: "M9 9h11v11H9zM6 15H4V4h11v2",
    code: "M8 7l-5 5 5 5M16 7l5 5-5 5",
    device: "M7 7h10v10H7zM10 3v4M14 3v4M10 17v4M14 17v4M3 10h4M3 14h4M17 10h4M17 14h4",
    install: "M12 4v11M7 11l5 5 5-5M5 20h14",
    logs: "M4 5h16v14H4zM8 10l2 2-2 2M12.5 14.5H16",
    settings: "M4 7h9M17 7h3M15 4.5v5M4 17h3M11 17h9M9 14.5v5",
    build: "M15 4l5 5-3 3-5-5zM13.5 8.5L4.5 17.5l2 2 9-9",
    bug: "M9 8a3 3 0 0 1 6 0M8 9h8v5a4 4 0 0 1-8 0zM4 8l4 3M20 8l-4 3M5 20l3.5-4M19 20l-3.5-4M3.5 14H8M16 14h4.5",
    usb: "M9 3v5M15 3v5M7 8h10v4a5 5 0 0 1-10 0zM12 17v4",
    wifi: "M4 10a12 12 0 0 1 16 0M7 13.5a7.5 7.5 0 0 1 10 0M12 17.5h.01",
    mesh: `${dot(12, 5)}${dot(5, 18)}${dot(19, 18)}M11 7l-5 9M13 7l5 9M7 18h10`,
    file: "M6 3h8l4 4v14H6zM14 3v4h4",
} as const;

export type IconName = keyof typeof ICONS;

export function Icon({ name }: { name: IconName }) {
    return (
        <svg className="icon" viewBox="0 0 24 24" aria-hidden="true">
            <path d={ICONS[name]} strokeWidth={name === "more" ? 3 : undefined} />
        </svg>
    );
}

type ButtonProps = ComponentProps<"button"> & { kind?: "primary" | "debug" | "quiet" | "danger"; icon?: IconName };

export function Button({ kind, icon, className = "", children, ...props }: ButtonProps) {
    return (
        <button type="button" className={`btn ${kind ?? ""} ${className}`} {...props}>
            {icon && <Icon name={icon} />}
            <span>{children}</span>
        </button>
    );
}

export function IconButton({ icon, label, ...props }: ComponentProps<"button"> & { icon: IconName; label: string }) {
    return (
        <button type="button" className="icon-btn" aria-label={label} title={label} {...props}>
            <Icon name={icon} />
        </button>
    );
}

export function CopyButton({ text, label }: { text: string; label: string }) {
    return <IconButton icon="copy" label={label} onClick={() => void copyText(text).then(() => notify("Copied"), notifyError)} />;
}

export interface MenuItem {
    label: string;
    danger?: boolean;
    disabled?: boolean;
    run(): void;
}

/** Next to its button, or at the bottom of a phone. */
export function Menu({ label, items }: { label: string; items: readonly (MenuItem | false | undefined)[] }) {
    const [open, setOpen] = useState(false);
    const root = useRef<HTMLDivElement>(null);
    const close = () => {
        setOpen(false);
        root.current?.querySelector("button")?.focus();
    };
    return (
        <div
            className="menu"
            ref={root}
            onKeyDown={ev => {
                if (open && ev.key === "Escape") {
                    ev.stopPropagation();
                    close();
                }
            }}
        >
            <IconButton icon="more" label={label} aria-expanded={open} onClick={() => setOpen(!open)} />
            {open && (
                <>
                    <div className="scrim" onClick={close} />
                    <div className="menu-items">
                        {items.map(
                            item =>
                                item && (
                                    <button
                                        key={item.label}
                                        type="button"
                                        className={item.danger ? "danger" : ""}
                                        disabled={item.disabled}
                                        onClick={() => {
                                            close();
                                            item.run();
                                        }}
                                    >
                                        {item.label}
                                    </button>
                                ),
                        )}
                    </div>
                </>
            )}
        </div>
    );
}

/** In the middle of a wide window, at the bottom of a phone. */
export function Dialog({ title, onClose, children }: { title: string; onClose(): void; children: ReactNode }) {
    const ref = useRef<HTMLDialogElement>(null);
    const id = useId();
    useEffect(() => {
        const dialog = ref.current!;
        dialog.showModal();
        // On a phone that would open the keyboard over the rest of it
        const field = matchMedia("(pointer: fine)").matches && dialog.querySelector<HTMLElement>("input:not([type=radio])");
        (field || dialog.querySelector("h2")!).focus();
    }, []);
    return (
        <dialog ref={ref} aria-labelledby={id} onClose={onClose} onMouseDown={ev => ev.target === ref.current && ref.current.close()}>
            <div className="dialog">
                <header>
                    <h2 id={id} tabIndex={-1}>{title}</h2>
                    <IconButton icon="close" label="Close" onClick={() => ref.current?.close()} />
                </header>
                {children}
            </div>
        </dialog>
    );
}

export function Notice({ level = "info", children }: { level?: "info" | "warn" | "error"; children: ReactNode }) {
    return (
        <div className={`notice ${level}`} role={level === "error" ? "alert" : undefined}>
            {children}
        </div>
    );
}

export function Badge({ kind = "", children, title }: { kind?: "" | "ok" | "debug" | "bad"; children: ReactNode; title?: string }) {
    return (
        <span className={`badge ${kind}`} title={title}>
            {children}
        </span>
    );
}

/** Without a value: working, for an unknown time. */
export function Progress({ value, label }: { value?: number; label: string }) {
    return <progress max={1} value={value} aria-label={label} />;
}

export function Section({ title, aside, children }: { title: string; aside?: ReactNode; children: ReactNode }) {
    return (
        <section className="section">
            <header>
                <h2>{title}</h2>
                {aside}
            </header>
            {children}
        </section>
    );
}

/** A line that opens. */
export function Details({ title, children }: { title: ReactNode; children: ReactNode }) {
    return (
        <details>
            <summary>
                <Icon name="chevron" />
                {title}
            </summary>
            <div className="details-body">{children}</div>
        </details>
    );
}

export function QrCode({ payload }: { payload: string }) {
    const [svg, setSvg] = useState("");
    useEffect(() => {
        let current = true;
        void renderQrSvg(payload).then(made => current && setSvg(made));
        return () => void (current = false);
    }, [payload]);
    return <div className="qr" role="img" aria-label={`QR code ${payload}`} dangerouslySetInnerHTML={{ __html: svg }} />;
}

/** An element that is not React's. */
export function Foreign({ element, className, onMount }: { element: HTMLElement; className: string; onMount?(): void }) {
    const ref = useRef<HTMLDivElement>(null);
    useEffect(() => {
        ref.current?.append(element);
        onMount?.();
        return () => element.remove();
    }, [element]);
    return <div ref={ref} className={className} />;
}
