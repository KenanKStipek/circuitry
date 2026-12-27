import type { Text } from "@codemirror/state";
import type { Position } from "../core/bindings";

/**
 * Where the core's position is in the editor's text. The core counts columns in characters, the
 * editor in UTF-16 units: `😀` is one of the first and two of the second. A position that the text
 * doesn't have is at the end of its line, or of the text.
 */
export function placeOf(text: Text, { line, column }: Position): number {
  if (line >= text.lines) return text.length;
  const { from, to, text: words } = text.line(line + 1);
  let at = 0;
  for (let left = column; left > 0 && at < words.length; left--) at += words.codePointAt(at)! > 0xffff ? 2 : 1;
  return Math.min(from + at, to);
}

/** The one stretch of `before` that has to be replaced to get `after`. */
export function changeBetween(before: string, after: string): { from: number; to: number; insert: string } {
  const most = Math.min(before.length, after.length);
  let same = 0;
  while (same < most && before[same] === after[same]) same++;
  let end = 0;
  while (end < most - same && before.at(-1 - end) === after.at(-1 - end)) end++;
  return { from: same, to: before.length - end, insert: after.slice(same, after.length - end) };
}
