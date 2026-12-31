import { Text } from "@codemirror/state";
import { changeBetween, placeOf } from "../write/places";
import type { Position } from "./bindings";
import type { Core, ElectricityReport, Engines, Inspection, Platform, Settings } from "./core";
import { standInFolder } from "./stand-in-folder";
import { standInRuns } from "./stand-in-runs";
import { standInThemes } from "./stand-in-themes";

/** What a first start has (`Settings::default` in `studio-core`). */
export const firstSettings: Settings = {
  theme: "catppuccin-mocha",
  follow_system: false,
  light_theme: "catppuccin-latte",
  dark_theme: "catppuccin-mocha",
  press_on_mouse_down: true,
  panes: {},
  keep_runs: 200,
  model: null,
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

const NO_REPORT: ElectricityReport = {
  line: "",
  news: null,
  problem: null,
  older: null,
  asks: false,
  waits: false,
  path_advice: null,
};

/** What the app says of electricity at its start. */
const electricityReports: Record<string, ElectricityReport> = {
  new: {
    ...NO_REPORT,
    line: "electricity 0.4.0 in ~/.local/bin",
    news: "electricity 0.4.0 is in ~/.local/bin now",
    path_advice: { folder: "~/.local/bin", line: 'export PATH="$HOME/.local/bin:$PATH"', file: "~/.zshrc" },
  },
  older: {
    ...NO_REPORT,
    line: "electricity 0.3.0 in ~/bin, older than the Studio’s 0.4.0",
    older: { place: "~/bin/electricity", version: "0.3.0", ours: "0.4.0" },
    asks: true,
  },
  replaced: {
    ...NO_REPORT,
    line: "electricity 0.4.0 in ~/bin",
    news: "electricity 0.4.0 is in ~/bin now",
  },
};

/** The one that a run would have then. */
const electricityThere: Record<string, Engines["electricity"]> = {
  new: { version: "0.4.0", new_enough: true, starts_from_a_step: true, place: "~/.local/bin/electricity" },
  older: { version: "0.3.0", new_enough: true, starts_from_a_step: false, place: "~/bin/electricity" },
  replaced: { version: "0.4.0", new_enough: true, starts_from_a_step: true, place: "~/bin/electricity" },
};

/**
 * Stands in for the app in a plain browser (`pnpm dev`) and in tests: recorded themes, settings
 * kept by the browser, and folders for documents and for themes that are only in memory. `?platform=windows` in the address
 * shows another system's keys, and `?theme=nord` starts with another theme. Runs are recorded too
 * (`stand-in-runs.ts`). `?electricity=new` is a first start, `?electricity=older` one with somebody
 * else's older electricity; `&looks=3000` finds it only after three seconds. With `?menu=first` its keys go to the menu, and
 * the page doesn't hear them, as with the native one.
 */
export function standInCore(address = new URLSearchParams(location.search)): Core {
  const platform = (address.get("platform") ?? "macos") as Platform;
  const folder = standInFolder(recordedDocuments);
  const textOf = async (path: string) => (await folder.readFile(path)).text;
  const settings = async () => {
    const saved = JSON.parse(localStorage.getItem(KEY) ?? "{}") as Partial<Settings>;
    const theme = address.get("theme");
    return { ...firstSettings, ...saved, ...(theme ? { theme } : {}) };
  };
  const inputsOf = async (path: string) => (await inspectLikeRecorded(await textOf(path))).inputs;
  const runs = standInRuns(address, inputsOf, textOf, async () => (await settings()).model);
  let electricity = address.get("electricity") ?? "none";
  return {
    ...folder,
    ...standInThemes(),
    settings,
    async saveSettings(settings) {
      localStorage.setItem(KEY, JSON.stringify(settings));
    },
    appInfo: async () => ({ version: "0.0.0", platform }),
    inspect: (_path, text) => inspectLikeRecorded(text),
    checkDocument: (_path, text) => inspectLikeRecorded(text),
    async setMenu(commands, onChosen) {
      if (address.get("menu") !== "first") return;
      const mod = platform === "macos" ? "metaKey" : "ctrlKey";
      const hear = (event: KeyboardEvent) => {
        if (!event.isTrusted || !event[mod]) return;
        const keys = `CmdOrCtrl+${event.shiftKey ? "SHIFT+" : ""}${event.key.toUpperCase()}`;
        const command = commands.find(({ accelerator }) => accelerator === keys);
        if (!command) return;
        event.preventDefault();
        event.stopImmediatePropagation();
        onChosen(command.id);
      };
      window.addEventListener("keydown", hear, true);
    },
    setUnsaved: async () => {},
    onLeave: async () => {},
    leave: async () => {},
    openLink: async () => {},
    async pageReady() {
      document.documentElement.dataset.ready = "true";
    },
    ...runs,
    async engines() {
      const engines = await runs.engines();
      return { ...engines, electricity: electricityThere[electricity] ?? engines.electricity };
    },
    async lookForElectricity() {
      await new Promise((resolve) => setTimeout(resolve, Number(address.get("looks") ?? 0)));
      return electricityReports[electricity] ?? NO_REPORT;
    },
    async replaceElectricity(_asked, replace) {
      if (replace) electricity = "replaced";
      return { ...electricityReports[electricity]!, asks: false };
    },
  };
}
