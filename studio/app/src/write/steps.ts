import type { Outline, Step } from "../core/core";
import type { Read } from "../core/bindings";
import type { StepId } from "../drawing/overlay";

/** A step, and the steps around it: the nearest one last. */
export type StepIn = { step: Step; around: Step[] };

export function allSteps(steps: Step[], around: Step[] = []): StepIn[] {
  return steps.flatMap((step) => [{ step, around }, ...allSteps(step.steps, [...around, step])]);
}

export const nameOf = (step: Step) => step.name?.text || step.kind || "a step";

/** `box` is where the drawing has it: the step, or the question of a loop. */
export type Reader = { id: StepId; box: StepId; words: string };

/** Who reads what this step wrote: `fix › while`, `patch, next pass`. */
export const readersOf = (outline: Outline, id: StepId) => readersWhere(outline, (read) => read.step === id);

/** Who reads `input.<name>`, or something in it. */
export const readersOfInput = (outline: Outline, name: string) =>
  readersWhere(outline, ({ path }) => `${path}.`.startsWith(`input.${name}.`));

function readersWhere(outline: Outline, isIt: (read: Read) => boolean): Reader[] {
  const readers = allSteps(outline.steps).flatMap(({ step }) =>
    step.reads.filter(isIt).map((read) => ({
      id: step.document_path,
      box: step.document_path + (asksWith(step, read) && step.kind === "loop" ? ".while" : ""),
      words: readerWords(step, read),
    })),
  );
  const own = outline.reads.some(isIt) ? [{ id: "", box: "", words: "the document" }] : [];
  return [...readers, ...own].filter(({ words }, index, all) => all.findIndex((other) => other.words === words) === index);
}

const asksWith = ({ condition, document_path }: Step, read: Read) =>
  condition !== null && read.document_path.startsWith(`${document_path}.${condition.field}`);

function readerWords(step: Step, read: Read): string {
  const nextPass = /\.prev\./.test(read.path);
  return nameOf(step) + (asksWith(step, read) ? ` › ${step.condition!.field}` : "") + (nextPass ? ", next pass" : "");
}

/** What a step reads, each path once. */
export const readsOf = (step: Step | undefined): Read[] =>
  (step?.reads ?? []).filter(({ path }, index, all) => all.findIndex((other) => other.path === path) === index);

export type StatePath = { path: string; about: string; step: StepId };

/**
 * How the step `here` can say what other steps wrote: by its name if both are in the same steps, or
 * the other one is in those around it; with `prev` for the pass before; with `last` for a loop that
 * has ended.
 */
export function statePathsFor(outline: Outline, here: StepId | null): StatePath[] {
  const all = allSteps(outline.steps);
  const index = all.findIndex(({ step }) => step.document_path === here);
  const reader = all[index];
  const holders: (Step | undefined)[] = reader ? [undefined, ...reader.around, reader.step] : [undefined];
  return all.flatMap(({ step, around }, at): StatePath[] => {
    const name = step.name?.text;
    if (!name || !step.state_path || step.file) return [];
    const holder = around.at(-1);
    const found = (path: string, about: string) => ({ path, about, step: step.document_path });
    const loop = holder?.kind === "loop" && holder.flow === "chain" && holders.includes(holder) ? holder : undefined;
    const before = reader === undefined || at < index || holder === reader.step;
    const paths: StatePath[] = [];
    if (before && holders.includes(holder)) {
      if (step !== reader?.step && !reader?.around.includes(step)) paths.push(found(`prime.${name}.value`, step.kind));
    } else if (before) {
      paths.push(found(`${step.state_path.replaceAll("iter_<N>", "last")}.value`, step.kind));
    }
    if (loop?.name && holder !== reader?.step) {
      paths.push(found(`prime.${loop.name.text}.prev.${name}.value`, `${step.kind}, the pass before`));
    }
    return paths;
  });
}

/**
 * The quick look at a text doesn't read the documents that it uses. The steps that the last full
 * check had for them stay until the next one, so that they don't come and go with every letter.
 */
export function withUsedSteps(now: Outline, checked: Outline | undefined): Outline {
  if (!checked) return now;
  const used = allSteps(checked.steps).filter(({ step }) => step.uses && step.steps.some(({ file }) => file !== null));
  if (used.length === 0) return now;
  const fill = (step: Step): Step => {
    const document = step.uses?.document.text;
    const before = step.steps.length === 0 && used.find((other) => other.step.uses!.document.text === document)?.step;
    if (before) {
      const steps = before.steps.map((inside) => moved(inside, before.document_path, step.document_path));
      return { ...step, flow: before.flow, steps };
    }
    return { ...step, steps: step.steps.map(fill) };
  };
  return { ...now, steps: now.steps.map(fill) };
}

function moved(step: Step, from: string, to: string): Step {
  const move = (id: string) => (id.startsWith(`${from}.`) ? to + id.slice(from.length) : id);
  return {
    ...step,
    document_path: move(step.document_path),
    reads: step.reads.map((read) => ({
      ...read,
      step: read.step === null ? null : move(read.step),
      document_path: move(read.document_path),
    })),
    steps: step.steps.map((inside) => moved(inside, from, to)),
  };
}

/** What the outline says apart from where it says it: equal while only words of a text are typed. */
export const withoutPlaces = (outline: Outline): string =>
  JSON.stringify(outline, (key, value: unknown) => (key === "span" || key === "fields" || key === "read_to" ? undefined : value));
