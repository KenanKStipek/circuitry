import type { ValueRow } from "../core/core";

/** What a row of the Store is known by, also a heading, which has no value of its own. */
export const keyOf = (row: ValueRow) => row.id ?? `heading ${row.name}`;

/** The rows without those in a group that is folded. */
export function unfolded(rows: ValueRow[], folded: ReadonlySet<string>): ValueRow[] {
  let hidden = Infinity;
  return rows.filter((row) => {
    if (row.depth > hidden) return false;
    hidden = row.is_group && folded.has(keyOf(row)) ? row.depth : Infinity;
    return true;
  });
}

/** The groups around a row, the nearest one first. */
export function groupsAround(rows: ValueRow[], key: string): ValueRow[] {
  const at = rows.findIndex((row) => keyOf(row) === key);
  let depth = rows[at]?.depth ?? 0;
  return rows
    .slice(0, Math.max(at, 0))
    .reverse()
    .filter((row) => {
      if (row.depth >= depth) return false;
      depth = row.depth;
      return true;
    });
}
