/**
 * The MatterForge page in the sidebar: the web IDE (packages/web) in a frame, which keeps its styles and its workers apart
 * from Home Assistant's. The IDE finds `matterforge` on its frame (src/ota/host.ts) and has no token of its own.
 */
class MatterForgePanel extends HTMLElement {
    #hass;

    set hass(hass) {
        this.#hass = hass;
    }

    set panel(panel) {
        if (this.firstChild) {
            return;
        }
        const frame = document.createElement("iframe");
        frame.title = "MatterForge";
        frame.allow = "serial; clipboard-write";
        // Home Assistant gives the panel no height, only padding for the safe areas
        const insets = "var(--safe-area-inset-top, 0px) - var(--safe-area-inset-bottom, 0px)";
        frame.style.cssText = `display: block; width: 100%; height: calc(100dvh - ${insets}); border: 0`;
        frame.matterforge = {
            send: (path, init) => this.#hass.fetchWithAuth(`/api/matterforge/${path}`, init),
            toggleMenu: () => this.dispatchEvent(new CustomEvent("hass-toggle-menu", { bubbles: true, composed: true })),
        };
        frame.src = panel.config.page;
        this.style.display = "block";
        this.append(frame);
    }
}

customElements.define("matterforge-panel", MatterForgePanel);
