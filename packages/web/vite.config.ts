import { fileURLToPath } from "node:url";
import { defineConfig } from "vite";

const here = (path: string) => fileURLToPath(new URL(path, import.meta.url));

// The SDK and drivers are consumed as TypeScript sources straight from packages/ (read-only), exactly like the
// Rust host does; packages/web stays a standalone npm package with no workspace install required.
export default defineConfig({
    resolve: {
        alias: [
            { find: /^@matterforge\/sdk$/, replacement: here("../sdk/src/index.ts") },
            { find: /^@matterforge\/driver-(bme280|sht4x|ir-ac|smart-switch)$/, replacement: here("../drivers/$1/index.ts") },
        ],
    },
    server: {
        fs: { allow: [here("../.."), here(".")] },
    },
    worker: {
        format: "es",
    },
    build: {
        target: "es2022",
        chunkSizeWarningLimit: 2048,
    },
});
