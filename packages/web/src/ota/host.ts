/** Home Assistant shows this page in a frame of its own origin; the frame signs the requests in (custom_components/matterforge). */

import type { Send } from "./fabric.ts";

export interface HomeAssistantHost {
    send: Send;
    toggleMenu(): void;
}

export function homeAssistantHost(): HomeAssistantHost | undefined {
    try {
        return (window.frameElement as (Element & { matterforge?: HomeAssistantHost }) | null)?.matterforge;
    } catch {
        return undefined; // in a frame of another origin
    }
}
