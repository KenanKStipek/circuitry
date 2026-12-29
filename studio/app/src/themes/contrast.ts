import { contrastRatio, convertColor, formatColor, mixColor, parseColor, toGamut, type Color } from "@ui-sdk/core/color";
import type { Colors } from "../core/core";

type Role = keyof Colors;
/** A role, or a mix as in the style sheets: so many percent of one in another. */
type Paint = Role | [Role, percent: number, Role];

/** Something that text or a sign is on, by a name for people. */
export type Surface = { name: string; paint: Paint };
/** What is read, and on what. The role is the one to change when it can't be. */
export type Pair = { role: Role; ink: Paint; on: Surface; least: number };

/** WCAG 2.2: 1.4.3 for text, 1.4.11 for signs and the borders that say something. */
const TEXT = 4.5;
const SIGN = 3;

const tint = (role: Role, percent: number): Paint => [role, percent, "background"];
const SURFACES = {
  background: "Background",
  bars: "Bars",
  raised: "Raised",
  selection: "Selection",
  bar: "a bar of the timeline",
  decisionBar: "a decision in the timeline",
  asked: "a question that waits",
  loop: "a running loop",
  running: "a running step",
  reference: "what a step reads",
  hovered: "a row under the mouse",
  lines: "the selected step’s lines",
  marked: "marked text",
  warning: "a warning",
  problem: "a problem",
  found: "what Find found",
  same: "words like the marked one",
  bracket: "a bracket’s other half",
  changed: "changed lines",
  added: "added lines",
  removed: "removed lines",
  addedWords: "added words",
  removedWords: "removed words",
} as const;
const PAINTS: Record<keyof typeof SURFACES, Paint> = {
  background: "background",
  bars: "bg_inset",
  raised: "bg_surface",
  selection: "selection_bg",
  bar: tint("text", 22),
  decisionBar: tint("accent_secondary", 40),
  asked: tint("accent_secondary", 13),
  loop: tint("accent_primary", 5),
  running: tint("accent_primary", 13),
  reference: tint("accent_primary", 20),
  hovered: tint("selection_bg", 35),
  lines: tint("selection_bg", 60),
  marked: tint("accent_primary", 32),
  warning: tint("warning", 9),
  problem: tint("error", 9),
  found: tint("warning", 26),
  same: tint("accent_primary", 16),
  bracket: tint("text", 18),
  changed: tint("accent_primary", 10),
  added: tint("status_done", 12),
  removed: tint("error", 12),
  addedWords: tint("status_done", 30),
  removedWords: tint("error", 30),
};
type Place = keyof typeof SURFACES;

const on = (least: number, role: Role, places: Place[], ink: Paint = role): Pair[] =>
  places.map((place) => ({ role, ink, least, on: { name: SURFACES[place], paint: PAINTS[place] } }));

/**
 * Everything that is read on something else in the page. A browser test looks at each screen and
 * fails for a pair that isn't here. Text on a filled button or tab isn't, for its color is chosen for
 * the fill (`textOn`); nor are the colors of the document's text on a mark that stays for a moment.
 */
export const PAIRS: Pair[] = [
  ...on(TEXT, "text", ["background", "bars", "raised", "loop", "running", "hovered", "lines", "warning", "problem"]),
  ...on(TEXT, "text", ["bar", "decisionBar", "asked"]),
  ...on(TEXT, "text", ["marked", "found", "same", "bracket", "changed", "added", "removed", "addedWords", "removedWords"]),
  ...on(TEXT, "selection_fg", ["selection"]),
  ...on(TEXT, "fg_muted", ["background", "bars", "loop", "hovered"]),
  ...on(TEXT, "dim", ["background", "bars", "loop", "lines", "removed"]),
  ...on(TEXT, "accent_primary", ["background", "bars", "loop", "running", "reference", "lines", "warning", "problem"]),
  ...on(TEXT, "accent_secondary", ["background", "bars", "loop", "lines"]),
  ...on(SIGN, "accent_secondary", ["selection", "asked"]),
  ...on(TEXT, "status_done", ["background", "bars", "lines", "added", "removed"]),
  ...on(TEXT, "warning", ["background", "bars", "lines", "warning", "added", "removed"]),
  ...on(TEXT, "warning", ["background", "bars", "lines"], ["warning", 72, "error"]),
  ...on(TEXT, "error", ["background", "bars", "problem"]),
  ...on(SIGN, "status_info", ["background", "bars"]),
  ...on(SIGN, "border_focused", ["background", "bars"]),
];

const read = (hex: string): Color => parseColor(hex)!;

/** The color of a paint, as the browser mixes it. */
export function paintColor(paint: Paint, colors: Colors): Color {
  if (typeof paint === "string") return read(colors[paint]);
  const [role, percent, into] = paint;
  return mixColor(read(colors[into]), read(colors[role]), percent / 100);
}

const contrastOf = (pair: Pair, colors: Colors) => contrastRatio(paintColor(pair.ink, colors), paintColor(pair.on.paint, colors));
const has = (paint: Paint, role: Role) => (typeof paint === "string" ? paint === role : paint.includes(role));

/** A role that can't be read well enough somewhere. */
export type Weak = {
  role: Role;
  /** Where it's the hardest to read, for what it needs there. */
  on: string;
  contrast: number;
  least: number;
  /** The nearest color that can be read everywhere, or null if no lighter or darker one can. */
  better: string | null;
};

/** The roles that can't be read well enough on something that they are on. */
export function weakRoles(colors: Colors): Weak[] {
  return [...new Set(PAIRS.map(({ role }) => role))].flatMap((role) => {
    const pairs = PAIRS.filter((pair) => pair.role === role);
    const measured = pairs.map((pair) => ({ pair, contrast: contrastOf(pair, colors) }));
    const need = (it: (typeof measured)[number]) => it.contrast / it.pair.least;
    const worst = measured.reduce((a, b) => (need(b) < need(a) ? b : a));
    if (need(worst) >= 1) return [];
    const { on, least } = worst.pair;
    return [{ role, on: on.name, contrast: worst.contrast, least, better: nearestReadable(role, pairs, colors) }];
  });
}

/** The steps of lightness in which a color is looked for: large ones first, and then small ones. */
const [LARGE, SMALL] = [0.02, 0.002];

/** The color with the same hue that is just light or dark enough for all of the pairs. */
function nearestReadable(role: Role, pairs: Pair[], colors: Colors): string | null {
  const color = convertColor(read(colors[role]), "oklch");
  const [lightness, chroma, hue] = color.coords;
  // What it is on stays the same, unless that is a mix with it.
  const fixed = pairs.map((pair) => (has(pair.on.paint, role) ? null : paintColor(pair.on.paint, colors)));
  const readable = (next: number) => {
    if (next < 0 || next > 1) return null;
    const other = formatColor(toGamut({ ...color, coords: [next, chroma, hue] }), "hex");
    const changed = { ...colors, [role]: other };
    const isEnough = (pair: Pair, index: number) =>
      contrastRatio(paintColor(pair.ink, changed), fixed[index] ?? paintColor(pair.on.paint, changed)) >= pair.least;
    return pairs.every(isEnough) ? other : null;
  };
  const from = lightness ?? 0;
  for (let large = 0; large < 1; large += LARGE) {
    if (!readable(from + large + LARGE) && !readable(from - large - LARGE)) continue;
    for (let away = large; away < large + LARGE + SMALL; away += SMALL) {
      const found = readable(from + away) ?? readable(from - away);
      if (found) return found;
    }
  }
  return null;
}
