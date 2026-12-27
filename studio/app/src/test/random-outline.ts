import type { Outline, Step } from "../core/core";

/** The same numbers for the same seed (mulberry32). */
function randomNumbers(seed: number) {
  let state = seed;
  return () => {
    state = (state + 0x6d2b79f5) | 0;
    let mixed = Math.imul(state ^ (state >>> 15), 1 | state);
    mixed = (mixed + Math.imul(mixed ^ (mixed >>> 7), 61 | mixed)) ^ mixed;
    return ((mixed ^ (mixed >>> 14)) >>> 0) / 4294967296;
  };
}

const NOWHERE = { start: { line: 0, column: 0, offset: 0 }, end: { line: 0, column: 0, offset: 0 } };
export const written = (text: string) => ({ text, span: NOWHERE });

/** A step with only what the drawing looks at. */
export function aStep(kind: string, path: string, more: Partial<Step> = {}): Step {
  return {
    kind,
    name: null,
    branch: "effects",
    document_path: path,
    state_path: null,
    span: NOWHERE,
    alias: false,
    fields: [],
    flow: "chain",
    each: null,
    min_iterations: null,
    provider: null,
    condition: null,
    limits: [],
    reads: [],
    uses: null,
    file: null,
    steps: [],
    ...more,
  };
}

export const anOutline = (steps: Step[], flow: Outline["flow"] = "chain"): Outline => ({
  name: null,
  flow,
  fields: [],
  steps,
  reads: [],
  read_to: null,
});

/** A document that nobody would write: any step in any other, with names of any length. */
export function randomOutline(seed: number): Outline {
  const random = randomNumbers(seed);
  const below = (most: number) => Math.floor(random() * most);
  const chance = (part: number) => random() < part;
  const pick = <T>(items: readonly T[]) => items[below(items.length)]!;
  const words = (most: number) => pick(["Is it done? ", "long_name_", "W", "state.prime.x.value == "]).repeat(1 + below(most));
  let left = 60;

  const list = (path: string, branch: Step["branch"], depth: number, most: number): Step[] =>
    Array.from({ length: below(most + 1) }, (_, index) => step(`${path}${branch}[${index}]`, branch, depth));

  const step = (path: string, branch: Step["branch"], depth: number): Step => {
    left--;
    const plain = depth > 6 || left < 0;
    const kind = pick(
      plain ? ["prompt", "tool", "yield", ""] : ["prompt", "tool", "if", "if", "loop", "dynamic", "reflector", "use"],
    );
    const inside = `${path}.`;
    const effects = () => list(inside, "effects", depth + 1, 4);
    const asks = (field: string) => ({
      field,
      mode: pick(["cel", "model"]),
      text: chance(0.9) ? written(words(6)) : null,
      span: NOWHERE,
    });
    const own: Partial<Step> = {
      branch,
      name: chance(0.8) ? written(words(4)) : null,
      flow: chance(0.4) ? "tree" : "chain",
      provider: kind === "tool" ? words(3) : null,
      limits: chance(0.5) ? [{ name: "max_iterations", value: 1 + below(12), span: NOWHERE }] : [],
    };
    switch (kind) {
      case "if": {
        const steps = [...list(inside, "then", depth + 1, 4), ...list(inside, "else", depth + 1, chance(0.5) ? 0 : 4)];
        return aStep(kind, path, { ...own, condition: asks("if"), steps });
      }
      case "loop": {
        const each = chance(0.4) ? { in: words(3), as: words(1) } : null;
        return aStep(kind, path, {
          ...own,
          each,
          condition: each ? null : asks("while"),
          min_iterations: chance(0.4) ? 1 : null,
          steps: list(inside, "body", depth + 1, 5),
        });
      }
      case "dynamic":
        return aStep(kind, path, {
          ...own,
          steps: [...effects(), ...(chance(0.3) ? list(inside, "finally", depth + 1, 3) : [])],
        });
      case "reflector":
      case "use":
        return aStep(kind, path, { ...own, steps: effects() });
      default:
        return aStep(kind, path, own);
    }
  };
  const steps = [...list("", "effects", 0, 6), ...(chance(0.3) ? list("", "finally", 0, 3) : [])];
  return anOutline(steps, chance(0.2) ? "tree" : "chain");
}
