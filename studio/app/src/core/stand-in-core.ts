import { Text } from "@codemirror/state";
import { changeBetween, placeOf } from "../write/places";
import type { Position } from "./bindings";
import type { Core, Inspection, Platform, Settings, Theme } from "./core";
import recordedThemes from "./recorded-themes.json";
import { standInFolder } from "./stand-in-folder";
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
  const [before, now] = [Text.of(like.text.split("\n")), Text.of(text.split("\n"))];
  const { from, to, insert } = like;
  return JSON.parse(JSON.stringify(like.inspection), (_key, value: unknown) => {
    if (value === null || typeof value !== "object" || !("column" in value)) return value;
    const place = placeOf(before, value as Position);
    const at = place >= to ? place + insert.length - (to - from) : Math.min(place, from + insert.length);
    const line = now.lineAt(at);
    return { line: line.number - 1, column: Array.from(line.text.slice(0, at - line.from)).length, offset: 0 };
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
 * shows another system's keys, and `?theme=nord` starts with another theme. Runs are recorded too
 * (`stand-in-runs.ts`).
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
    inspect: (_path, text) => inspectLikeRecorded(text),
    checkDocument: (_path, text) => inspectLikeRecorded(text),
    setMenu: async () => {},
    setUnsaved: async () => {},
    onLeave: async () => {},
    leave: async () => {},
    openLink: async () => {},
    async pageReady() {
      document.documentElement.dataset.ready = "true";
    },
    ...standInRuns(address, async (path) => (await inspectLikeRecorded((await folder.readFile(path)).text)).inputs),
  };
}
