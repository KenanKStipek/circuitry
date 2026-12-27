import type { Core, Inspection, Platform, Settings, Theme } from "./core";
import { standInFolder } from "./stand-in-folder";
import recordedThemes from "./recorded-themes.json";
import { changeBetween } from "../write/places";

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

/** And of one of them with the mistakes that one makes while writing. */
async function recordedEdits(): ReturnType<typeof recordedDocuments> {
  const { default: recorded } = await import("./recorded-edits.json");
  return recorded as Awaited<ReturnType<typeof recordedDocuments>>;
}

/**
 * What is recorded of the text that is most like this one, with its places moved along: so the
 * outline and the drawing stay while one types, though nothing here can read a new step.
 */
export async function inspectLikeRecorded(text: string): Promise<Inspection> {
  const all = [...(await recordedDocuments()), ...(await recordedEdits())].map((document) => {
    const { from, to, insert } = changeBetween(document.text, text);
    return { ...document, from, to, insert, different: Math.max(to - from, insert.length) };
  });
  const like = all.reduce((nearest, other) => (other.different < nearest.different ? other : nearest));
  if (like.different === 0) return like.inspection;
  if (like.different > text.length / 2) return NOTHING;
  const linesBefore = (place: number) => like.text.slice(0, place).split("\n").length - 1;
  const [end, more] = [linesBefore(like.to), like.insert.split("\n").length - 1 - linesBefore(like.to) + linesBefore(like.from)];
  return JSON.parse(JSON.stringify(like.inspection), (_key, value) => {
    const isPlaceAfter = value !== null && typeof value === "object" && "column" in value && value.line > end;
    return isPlaceAfter ? { ...value, line: value.line + more } : value;
  }) as Inspection;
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
    inspect: inspectLikeRecorded,
    checkDocument: (_path, text) => inspectLikeRecorded(text),
    setMenu: async () => {},
    setUnsaved: async () => {},
    onLeave: async () => {},
    leave: async () => {},
    async pageReady() {
      document.documentElement.dataset.ready = "true";
    },
  };
}
