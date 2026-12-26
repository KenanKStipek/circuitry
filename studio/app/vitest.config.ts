import solid from "@solidjs/vite-plugin";
import { defineConfig } from "vitest/config";

/**
 * Unit and component tests, on Solid's browser build in development: Node otherwise resolves
 * solid-js to its server build, where nothing is reactive. solid-js, the @solidjs/ packages and UI
 * SDK are inlined so that Vite, not Node, resolves them, to one copy of each.
 */
const conditions = ["browser", "development"];

export default defineConfig({
  plugins: [solid()],
  resolve: { conditions },
  ssr: { resolve: { conditions, externalConditions: conditions } },
  optimizeDeps: { exclude: ["@ui-sdk/core"] },
  test: {
    environment: "jsdom",
    include: ["src/**/*.test.ts", "src/**/*.test.tsx"],
    setupFiles: ["./src/test/dom-setup.ts"],
    server: { deps: { inline: [/solid-js/, /@solidjs\//, /@ui-sdk\//] } },
  },
});
