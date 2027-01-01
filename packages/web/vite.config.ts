import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { defineConfig, type Plugin } from "vite";

const here = (p: string) => fileURLToPath(new URL(p, import.meta.url));

// Vite's static middleware (sirv) can emit `Content-Encoding: gzip` for `.tar.gz` files,
// causing browsers to transparently gunzip the 18 MB archive into an ~84 MB raw tar stream.
// Serve `public/sdks/*.tar.gz` as raw octet-stream bytes so SHA-256 verification and compact OPFS caching work.
function rawSdkArchives(): Plugin {
    const sdksDir = here("public/sdks");
    const middleware = (req: { url?: string }, res: { setHeader(k: string, v: string | number): void; end?: () => void }, next: () => void) => {
        const clean = req.url?.split("?")[0];
        if (clean && clean.startsWith("/sdks/") && clean.endsWith(".tar.gz")) {
            const name = path.basename(clean);
            const full = path.join(sdksDir, name);
            if (fs.existsSync(full)) {
                const stat = fs.statSync(full);
                res.setHeader("Content-Type", "application/octet-stream");
                res.setHeader("Content-Length", stat.size);
                res.setHeader("Cache-Control", "no-transform");
                fs.createReadStream(full).pipe(res as unknown as NodeJS.WritableStream);
                return;
            }
        }
        next();
    };
    return {
        name: "matterforge-raw-sdk-archives",
        configureServer(server) {
            server.middlewares.use(middleware);
        },
        configurePreviewServer(server) {
            server.middlewares.use(middleware);
        },
    };
}

// The SDK and drivers are consumed as TypeScript sources straight from packages/ (read-only), exactly like the
// Rust host does; packages/web stays a standalone npm package with no workspace install required.
export default defineConfig({
    plugins: [rawSdkArchives()],
    resolve: {
        alias: [
            { find: /^@matterforge\/sdk$/, replacement: here("../sdk/src/index.ts") },
            { find: /^@matterforge\/driver-(bme280|sht4x|ir-ac|smart-switch)$/, replacement: here("../drivers/$1/index.ts") },
        ],
    },
    server: {
        fs: { allow: [here("../.."), here(".")] },
        // `matterforge serve`. It compares Origin with Host, so Host has to stay that of this page
        proxy: { "/api": { target: "http://127.0.0.1:4180", changeOrigin: false } },
    },
    worker: {
        format: "es",
    },
    build: {
        target: "es2022",
        chunkSizeWarningLimit: 2048,
    },
});
