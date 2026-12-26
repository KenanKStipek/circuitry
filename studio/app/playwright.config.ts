import { defineConfig, devices } from "@playwright/test";

/**
 * The built page in a browser, with the stand-in for the app and under the app's own
 * Content-Security-Policy (`pnpm build && pnpm test:browser`). Pictures are compared on Linux only:
 * every system draws text its own way. CI makes them and compares them on the same image, so almost
 * nothing may differ: a word that changed is a few hundred pixels. CI keeps the pictures of a run
 * that failed; to renew them, put those in tests/pictures.
 */
export default defineConfig({
  testDir: "tests",
  fullyParallel: true,
  forbidOnly: !!process.env.CI,
  reporter: process.env.CI ? [["github"], ["list"]] : "list",
  workers: 2,
  snapshotPathTemplate: "tests/pictures/{arg}-{projectName}{ext}",
  ignoreSnapshots: process.platform !== "linux",
  expect: { toHaveScreenshot: { maxDiffPixels: 100, animations: "disabled" } },
  use: { baseURL: "http://localhost:5198", viewport: { width: 1440, height: 870 } },
  projects: [
    { name: "chromium", use: { ...devices["Desktop Chrome"], viewport: { width: 1440, height: 870 } } },
    { name: "webkit", use: { ...devices["Desktop Safari"], viewport: { width: 1440, height: 870 }, deviceScaleFactor: 1 } },
  ],
  webServer: { command: "pnpm preview", url: "http://localhost:5198", reuseExistingServer: !process.env.CI },
});
