import type { Core, Inspection, Platform, Settings, Theme } from "./core";
import { standInFolder } from "./stand-in-folder";
import recordedThemes from "./recorded-themes.json";

/** What a first start has (`Settings::default` in `studio-core`). */
export const firstSettings: Settings = {
  theme: "catppuccin-mocha",
  follow_system: false,
  light_theme: "catppuccin-latte",
  dark_theme: "catppuccin-mocha",
  press_on_mouse_down: true,
  panes: {},
};

const KEY = "studio-settings";

/** What the core says of the bundled documents, and of those in `studio-core/tests/drawings`. */
export async function recordedDocuments(): Promise<{ name: string; text: string; inspection: Inspection }[]> {
  const { default: recorded } = await import("./recorded-documents.json");
  return recorded as Awaited<ReturnType<typeof recordedDocuments>>;
}

const NOTHING: Inspection = {
  outline: { name: null, flow: "chain", fields: [], steps: [], reads: [], read_to: null },
  inputs: [],
  problems: [],
  unsupported: [],
};

/**
 * Stands in for the app in a plain browser (`pnpm dev`) and in tests: recorded themes, settings
 * kept by the browser, and a folder that is always the same. `?platform=windows` in the address
 * shows another system's keys, and `?theme=nord` starts with another theme.
 */
export function standInCore(address = new URLSearchParams(location.search)): Core {
  const platform = (address.get("platform") ?? "macos") as Platform;
  const folder = standInFolder(recordedDocuments);
  const inspect = async (text: string) =>
    (await recordedDocuments()).find((document) => document.text === text)?.inspection ?? NOTHING;
  return {
    ...folder,
    themes: async () => recordedThemes as Theme[],
    async settings() {
      const saved = JSON.parse(localStorage.getItem(KEY) ?? "{}") as Partial<Settings>;
      const theme = address.get("theme");
      return { ...firstSettings, ...saved, ...(theme ? { theme } : {}) };
    },
    async saveSettings(settings) {
      localStorage.setItem(KEY, JSON.stringify(settings));
    },
    appInfo: async () => ({ version: "0.0.0", platform }),
    /** Only knows the recorded texts. Any other one is empty here. */
    inspect,
    checkDocument: (_path, text) => inspect(text),
    setMenu: async () => {},
    setUnsaved: async () => {},
    onLeave: async () => {},
    leave: async () => {},
    async pageReady() {
      document.documentElement.dataset.ready = "true";
    },
  };
}
