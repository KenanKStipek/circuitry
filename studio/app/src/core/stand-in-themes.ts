import type { Colors, Core, DraftTheme, DrawnTheme, Theme, Themes, Version } from "./core";
import recordedRoles from "./recorded-theme-roles.json";
import recordedThemes from "./recorded-themes.json";

type ThemesCore = Pick<
  Core,
  "themes" | "lookAtThemes" | "drawTheme" | "createTheme" | "saveTheme" | "renameTheme" | "deleteTheme"
>;
type Follows = [role: string, dark: number, light: number];

const FOLDER = "~/.config/circuitry/themes";
const bases = recordedRoles.bases as unknown as Record<string, Record<string, { color: string; follows: Follows | null }>>;
const builtin = recordedThemes as Theme[];

const channels = (hex: string) => [1, 3, 5].map((at) => parseInt(hex.slice(at, at + 2), 16)) as [number, number, number];
const shade = (hex: string, factor: number) =>
  "#" +
  channels(hex)
    .map((channel) =>
      Math.min(255, Math.round(channel * factor))
        .toString(16)
        .padStart(2, "0"),
    )
    .join("");
function isDark(hex: string) {
  const [r, g, b] = channels(hex);
  return 299 * r + 587 * g + 114 * b < 128_000;
}

/** Draws a theme that starts from one of osi's own, as `ThemeFile::resolve` does. */
export function drawLikeOsi({ base, colors }: DraftTheme): DrawnTheme {
  const root = bases[base];
  if (!root) throw new Error(`there is no theme "${base}" to start from`);
  const dark = isDark(colors["background"] ?? root["background"]!.color);
  const colorOf = (role: string): string => {
    const { color, follows } = root[role]!;
    if (colors[role]) return colors[role];
    if (!follows) return color;
    const followed = colorOf(follows[0]);
    return followed === root[follows[0]]!.color ? color : shade(followed, dark ? follows[1] : follows[2]);
  };
  // In osi's order, which is that of the recorded answers.
  const roles = recordedRoles.drafts[0]![1] as unknown as DrawnTheme;
  return {
    dark,
    colors: Object.fromEntries(Object.keys(builtin[0]!.colors).map((role) => [role, colorOf(role)])) as Colors,
    roles: roles.roles.map(({ role }) => ({
      role,
      color: colorOf(role),
      own: role in colors,
      follows: root[role]!.follows?.[0] ?? null,
    })),
  };
}

const textOf = ({ base, colors }: DraftTheme) =>
  `base = "${base}"\n\n[colors]\n${Object.entries(colors)
    .map(([role, color]) => `${role} = "${color}"\n`)
    .join("")}`;

/** Reads the lines that people write in a theme file. The app reads any TOML. */
function parse(name: string, text: string): DraftTheme | { line: number; sentence: string } {
  const draft: DraftTheme = { name, base: "", colors: {} };
  for (const [index, line] of text.split("\n").entries()) {
    const [, key, value] = /^(\w+)\s*=\s*"([^"]*)"\s*(?:#.*)?$/.exec(line) ?? [];
    if (key === "base") draft.base = value!;
    else if (key && key in bases["nord"]!) draft.colors[key] = value!;
    else if (key) return { line: index + 1, sentence: `there is no role "${key}"` };
    else if (!/^\s*(?:#.*|\[colors\])?$/.test(line)) return { line: index + 1, sentence: "this isn't valid TOML" };
  }
  return draft;
}

/**
 * A folder of themes in the browser's memory, with the rules of `studio-core`'s `themes`. Tests
 * change its files as an editor would, with `studioThemes` on the page's window.
 */
export function standInThemes(): ThemesCore {
  const files = new Map<string, string>();
  if (typeof window !== "undefined") Object.assign(window, { studioThemes: files });
  let sent = "";

  const list = (): Themes => {
    const all: Themes = { themes: [...builtin], problems: [], folder: FOLDER };
    for (const [name, text] of [...files].sort(([a], [b]) => (a < b ? -1 : 1))) {
      const read = parse(name, text);
      const version = text as Version;
      const has_comments = /(^|[^"])#/m.test(text);
      if ("sentence" in read) {
        const place = `${FOLDER}/${name}.toml:${read.line}`;
        all.problems.push({ name, place, sentence: read.sentence, has_comments, version });
        continue;
      }
      const { dark, colors, roles } = drawLikeOsi(read);
      all.themes.push({ name, title: name, dark, colors, own: { base: read.base, roles, has_comments, version } });
    }
    return all;
  };
  const send = () => {
    const now = list();
    sent = JSON.stringify(now);
    return now;
  };
  const check = (name: string, itself?: string) => {
    if (builtin.some((theme) => theme.name === name)) throw new Error(`"${name}" is the name of a built-in theme`);
    if (!name || /[<>:"/\\|?*]/.test(name)) throw new Error(`"${name}" can't be the name of a theme`);
    const other = [...files.keys()].find((other) => other !== itself && other.toLowerCase() === name.toLowerCase());
    if (other === name) throw new Error(`there is a theme "${name}" already`);
    if (other) throw new Error(`there is a theme "${other}", and not every system tells the two names apart`);
  };
  return {
    themes: async () => send(),
    async lookAtThemes() {
      const before = sent;
      const now = send();
      return sent === before ? null : now;
    },
    drawTheme: async (draft) => drawLikeOsi(draft),
    async createTheme(draft) {
      check(draft.name);
      files.set(draft.name, textOf(draft));
      return send();
    },
    async saveTheme(draft, seen) {
      const saved = (files.get(draft.name) ?? null) === seen;
      if (saved) files.set(draft.name, textOf(draft));
      return { saved, themes: send() };
    },
    async renameTheme(name, to) {
      check(to, name);
      files.set(to, files.get(name)!);
      files.delete(name);
      return send();
    },
    async deleteTheme(name) {
      files.delete(name);
      return send();
    },
  };
}
