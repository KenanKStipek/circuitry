import solid from "@solidjs/vite-plugin";
import tailwindcss from "@tailwindcss/vite";
import { defineConfig } from "vite";
import tauri from "./src-tauri/tauri.conf.json" with { type: "json" };

export default defineConfig({
  plugins: [tailwindcss(), solid()],
  // UI SDK's components and the core they load must be one copy.
  optimizeDeps: { exclude: ["@ui-sdk/core"] },
  server: { port: 5199, strictPort: true },
  // The built page is previewed and tested under the policy that the app gives it.
  preview: { port: 5198, strictPort: true, headers: { "Content-Security-Policy": tauri.app.security.csp } },
  build: {
    target: "safari16.4",
    // Fonts stay files: the policy has no data: address for them.
    assetsInlineLimit: 0,
  },
});
