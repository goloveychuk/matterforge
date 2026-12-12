type Child = Node | string | number | false | null | undefined | Child[];
type Props = Record<string, unknown> & { class?: string; style?: string; dataset?: Record<string, string> };

/** Tiny hyperscript: `h("button", { class: "btn", onclick }, "Build")`. */
export function h<K extends keyof HTMLElementTagNameMap>(tag: K, props?: Props | null, ...children: Child[]): HTMLElementTagNameMap[K] {
    const el = document.createElement(tag);
    for (const [key, value] of Object.entries(props ?? {})) {
        if (value === undefined || value === null || value === false) {
            continue;
        }
        if (key === "class") {
            el.className = String(value);
        } else if (key === "style") {
            el.setAttribute("style", String(value));
        } else if (key === "dataset") {
            Object.assign(el.dataset, value);
        } else if (key.startsWith("on") && typeof value === "function") {
            el.addEventListener(key.slice(2), value as EventListener);
        } else if (key in el && typeof value !== "string") {
            (el as unknown as Record<string, unknown>)[key] = value;
        } else {
            el.setAttribute(key, value === true ? "" : String(value));
        }
    }
    append(el, children);
    return el;
}

export function append(el: Element, children: Child[]) {
    for (const child of children) {
        if (child === null || child === undefined || child === false) {
            continue;
        }
        if (Array.isArray(child)) {
            append(el, child);
        } else {
            el.append(child instanceof Node ? child : String(child));
        }
    }
}

export function clear(el: Element, ...children: Child[]) {
    el.replaceChildren();
    append(el, children);
}

export function $(selector: string): HTMLElement {
    const el = document.querySelector<HTMLElement>(selector);
    if (!el) {
        throw new Error(`missing ${selector}`);
    }
    return el;
}
