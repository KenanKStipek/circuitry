import type { Core, Platform, Settings, Theme } from "./core";
import recordedThemes from "./recorded-themes.json";
import { standInRuns } from "./stand-in-runs";

/** What a first start has (`Settings::default` in `studio-core`). */
export const firstSettings: Settings = {
  theme: "catppuccin-mocha",
  follow_system: false,
  light_theme: "catppuccin-latte",
  dark_theme: "catppuccin-mocha",
  press_on_mouse_down: true,
  panes: {},
  keep_runs: 200,
};

const KEY = "studio-settings";

/**
 * Stands in for the app in a plain browser (`pnpm dev`) and in tests: recorded themes, settings
 * kept by the browser, and a folder that is always the same. `?platform=windows` in the address
 * shows another system's keys, and `?theme=nord` starts with another theme. Runs are recorded too
 * (`stand-in-runs.ts`).
 */
export function standInCore(address = new URLSearchParams(location.search)): Core {
  const platform = (address.get("platform") ?? "macos") as Platform;
  return {
    themes: async () => recordedThemes as Theme[],
    async settings() {
      const saved = JSON.parse(localStorage.getItem(KEY) ?? "{}") as Partial<Settings>;
      const theme = address.get("theme");
      return { ...firstSettings, ...saved, ...(theme ? { theme } : {}) };
    },
    async saveSettings(settings) {
      localStorage.setItem(KEY, JSON.stringify(settings));
    },
    appInfo: async () => ({ version: "0.0.0", platform, folder: null }),
    chooseFolder: async () => "~/code/parse-duration",
    setMenu: async () => {},
    async pageReady() {
      document.documentElement.dataset.ready = "true";
    },
    ...standInRuns(address),
  };
}
