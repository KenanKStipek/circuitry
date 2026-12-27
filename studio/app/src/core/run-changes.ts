import type { Changes, RunChange, RunList, RunListChange, RunView } from "./core";

/** Does `changes` to a list, as `Changes::apply` does in `studio-core`. What didn't change is the same object as before. */
export function applyChanges<T extends { id: string }>(list: T[], changes: Changes<T> | null): T[] {
  if (!changes) return list;
  const gone = new Set(changes.gone);
  const next = gone.size > 0 ? list.filter((item) => !gone.has(item.id)) : [...list];
  const place = (id: string) => next.findIndex((item) => item.id === id);
  for (const { after, item } of changes.put) {
    const at = place(item.id);
    if (at >= 0) next[at] = item;
    else next.splice(after === null ? 0 : place(after) + 1, 0, item);
  }
  return next;
}

export function applyRunChange(view: RunView, change: RunChange): RunView {
  return {
    run: change.run ?? view.run,
    steps: applyChanges(view.steps, change.steps),
    passes: applyChanges(view.passes, change.passes),
    decisions: applyChanges(view.decisions, change.decisions),
    written: applyChanges(view.written, change.written),
    story: applyChanges(view.story, change.story),
    timeline: applyChanges(view.timeline, change.timeline),
  };
}

export function applyRunListChange(list: RunList, change: RunListChange): RunList {
  return { totals: change.totals, lines: applyChanges(list.lines, change.lines) };
}
