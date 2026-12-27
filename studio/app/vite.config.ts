import solid from "@solidjs/vite-plugin";
import tailwindcss from "@tailwindcss/vite";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { defineConfig, type Plugin } from "vite";
import tauri from "./src-tauri/tauri.conf.json" with { type: "json" };

const csp = tauri.app.security.csp;

/** The preview gives the page a nonce for its styles, as Tauri does: a new one in the app each time. */
const previewNonce: Plugin = {
  name: "preview-nonce",
  configurePreviewServer(server) {
    server.middlewares.use((request, response, next) => {
      if (request.url?.split("?")[0] !== "/") return next();
      const page = readFileSync(join(import.meta.dirname, "dist/index.html"), "utf8");
      response.setHeader("Content-Type", "text/html");
      response.setHeader("Content-Security-Policy", csp.replace("style-src 'self'", "style-src 'self' 'nonce-preview'"));
      response.end(page.replaceAll("__TAURI_STYLE_NONCE__", "preview"));
    });
  },
};

export default defineConfig({
  plugins: [tailwindcss(), solid(), previewNonce],
  // UI SDK's components and the core they load must be one copy.
  optimizeDeps: { exclude: ["@ui-sdk/core"] },
  server: { port: 5199, strictPort: true },
  // The built page is previewed and tested under the policy that the app gives it.
  preview: { port: 5198, strictPort: true, headers: { "Content-Security-Policy": csp } },
  build: {
    target: "safari16.4",
    // Fonts stay files: the policy has no data: address for them.
    assetsInlineLimit: 0,
    // The page is on the disk beside the app, not across a network.
    chunkSizeWarningLimit: 1500,
  },
});
