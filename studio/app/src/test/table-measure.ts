import type { Measure } from "../drawing/measure";
import widths from "./font-widths.json";

const table: Record<string, Record<string, number>> = widths;

/** The typeface's own widths, letter by letter (tests/font-widths.spec.ts). Any other letter is as wide as an M. */
export const tableMeasure: Measure = (text, style) =>
  Array.from(text).reduce((sum, letter) => sum + (table[style]![letter] ?? table[style]!.M!), 0);
