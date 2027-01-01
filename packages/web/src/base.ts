/** Where the page is: a module is at app-<hash>/packages/web/src/ below it (build.ts). Workers need this too. */
export const BASE = new URL("../../../../", import.meta.url).href;
