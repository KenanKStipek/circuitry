import { RangeSet, StateEffect, StateField, type ChangeDesc, type EditorState, type Text } from "@codemirror/state";
import { Decoration, EditorView, GutterMarker, WidgetType, gutterLineClass, type DecorationSet } from "@codemirror/view";
import type { Inspection } from "../core/core";
import type { Fix, Span } from "../core/bindings";
import type { StepId } from "../drawing/overlay";
import { worksOnlyInCof } from "../runs/only-in-cof";
import { placeOf } from "./places";
import { allSteps } from "./steps";

/** A step of the document, where it is in the text now. */
export type PlacedStep = { id: StepId; from: number; to: number; /** Up to its first inner step. */ headTo: number };
export type Mark = "error" | "warning" | "unsupported";
export type PlacedFix = { from: number; to: number; insert: string };
export type PlacedProblem = {
  kind: Mark;
  words: string;
  /** Both are 0 for one without a place of its own. */
  from: number;
  to: number;
  /** Only the full check can say it. */
  needsDisk: boolean;
  fix: PlacedFix | null;
};
export type PlacedRead = { from: number; to: number; step: StepId };

/** What the core found in the text. Its places go with the text while it is changed. */
export type Found = {
  steps: PlacedStep[];
  problems: PlacedProblem[];
  reads: PlacedRead[];
  /** The step that is selected, here and in the outline and the drawing. */
  selected: StepId | null;
  /** The problems whose sentence is shown. In the line where one types, it waits for a pause. */
  told: ReadonlySet<string>;
};

const NOTHING: Found = { steps: [], problems: [], reads: [], selected: null, told: new Set() };

/**
 * What the core says of exactly this text. `settled`: the person has stopped typing for a while, and it
 * is the full check. Otherwise the problems that only that one can say stay as they were.
 */
export const setInspection = StateEffect.define<{ inspection: Inspection; settled: boolean }>();
/** Selects a step without a move of the cursor. */
export const selectStep = StateEffect.define<StepId | null>();

function placed({ outline, problems, unsupported }: Inspection, text: Text): Pick<Found, "steps" | "problems" | "reads"> {
  const own = allSteps(outline.steps).filter(({ step }) => step.file === null && !step.alias);
  const range = ({ start, end }: Span) => ({ from: placeOf(text, start), to: placeOf(text, end) });
  const steps = own.map(({ step }): PlacedStep => {
    const { from, to } = trimmed(range(step.span), text);
    const inner = step.steps.filter(({ file, alias }) => file === null && !alias).map(({ span }) => placeOf(text, span.start));
    const first = Math.min(...inner);
    const headTo = first < to ? text.lineAt(Math.max(text.lineAt(first).from - 1, from)).to : to;
    return { id: step.document_path, from, to, headTo };
  });
  const problem = (kind: Mark, message: string, path: string, span: Span | null, fix: Fix | null) => ({
    kind,
    words: withoutPlace(message, path),
    needsDisk: false,
    ...(span ? trimmed(range(span), text) : { from: 0, to: 0 }),
    fix: fix && { ...range(fix.span), insert: fix.text },
  });
  const reads = [...outline.reads, ...own.flatMap(({ step }) => step.reads)];
  return {
    steps,
    problems: [
      ...problems.map((p) => ({
        ...problem(p.severity, p.message, p.document_path, p.span, p.fix),
        needsDisk: p.needs_disk,
      })),
      ...unsupported.map((u) => problem("unsupported", onlyInCof(u), u.document_path, u.span, null)),
    ],
    reads: reads.flatMap(({ step, span }) => (step === null ? [] : [{ ...range(span), step }])),
  };
}

/** What cof has and electricity hasn't, where it is written. */
const onlyInCof = ({ kind, name }: Inspection["unsupported"][number]) =>
  kind === "tool" ? `electricity doesn’t have ${name} yet: the document runs with cof` : `${name} ${worksOnlyInCof(name)}`;

/** The sentence without the step that it begins with: it is shown at that step. */
function withoutPlace(message: string, path: string) {
  const [start, place = ""] = /^([\w.[\]-]+): /.exec(message) ?? [""];
  return place && (path === place || path.startsWith(`${place}.`)) ? message.slice(start.length) : message;
}

/** Without the empty lines and the indentation after its last word. */
function trimmed({ from, to }: { from: number; to: number }, text: Text) {
  const words = text.sliceString(Math.max(from, to - 200), to);
  return { from, to: Math.max(from, to - (words.length - words.trimEnd().length)) };
}

/** The innermost step at a place in the text. A place before a step in its line belongs to it too. */
export function stepAt(steps: PlacedStep[], place: number, text: Text): PlacedStep | undefined {
  const line = text.lineAt(place);
  const at = Math.max(place, line.from + (line.text.length - line.text.trimStart().replace(/^(- +)+/, "").length));
  return steps
    .filter(({ from, to }) => from <= at && at <= Math.max(to, text.lineAt(to).to))
    .reduce<PlacedStep | undefined>((inner, step) => (!inner || step.from >= inner.from ? step : inner), undefined);
}

const telling = ({ kind, words }: PlacedProblem) => `${kind} ${words}`;

function moved(found: Found, changes: ChangeDesc): Found {
  const move = <T extends { from: number; to: number }>(it: T): T => {
    const from = changes.mapPos(it.from, 1);
    return { ...it, from, to: Math.max(from, changes.mapPos(it.to, 1)) };
  };
  return {
    ...found,
    steps: found.steps.map((step) => ({ ...move(step), headTo: changes.mapPos(step.headTo, 1) })),
    problems: found.problems.map((problem) =>
      problem.to === 0 ? problem : { ...move(problem), fix: problem.fix && move(problem.fix) },
    ),
    reads: found.reads.map(move),
  };
}

export const foundField = StateField.define<Found>({
  create: () => NOTHING,
  update(found, transaction) {
    const { state, docChanged, selection, effects } = transaction;
    if (docChanged) found = moved(found, transaction.changes);
    if (docChanged || selection) {
      const selected = stepAt(found.steps, state.selection.main.head, state.doc)?.id ?? null;
      if (selected !== found.selected) found = { ...found, selected };
    }
    for (const effect of effects) {
      if (effect.is(selectStep)) found = { ...found, selected: effect.value };
      if (!effect.is(setInspection)) continue;
      const now = placed(effect.value.inspection, state.doc);
      // One whose text is gone went with it.
      const stays = ({ needsDisk, from, to }: PlacedProblem) => needsDisk && (from < to || to === 0);
      if (!effect.value.settled) now.problems.push(...found.problems.filter(stays));
      const line = state.doc.lineAt(state.selection.main.head);
      const isTold = (problem: PlacedProblem) =>
        effect.value.settled || found.told.has(telling(problem)) || state.doc.lineAt(problem.from).number !== line.number;
      // A step before it may be new or gone, and then its id is another one.
      const before = found.steps.find(({ id }) => id === found.selected);
      const still = before && now.steps.find(({ from }) => from === before.from);
      // With the cursor at the start nobody has chosen a step yet.
      const isChosen = found.selected !== null || state.selection.main.head > 0;
      const selected = still ?? (isChosen ? stepAt(now.steps, state.selection.main.head, state.doc) : undefined);
      found = { ...now, selected: selected?.id ?? null, told: new Set(now.problems.filter(isTold).map(telling)) };
    }
    return found;
  },
});

export const foundIn = (state: EditorState): Found => state.field(foundField, false) ?? NOTHING;

/** The problem to go on to from the cursor: the next one below, or the first. */
export function nextProblem(state: EditorState): PlacedProblem | undefined {
  const problems = foundIn(state).problems.filter(({ kind }) => kind !== "unsupported");
  problems.sort((a, b) => a.from - b.from);
  return problems.find(({ from }) => from > state.selection.main.head) ?? problems[0];
}

/** The fix for a problem in the line of the cursor. */
export function fixHere(state: EditorState): PlacedFix | undefined {
  const line = state.doc.lineAt(state.selection.main.head).number;
  return foundIn(state).problems.find(({ fix, from }) => fix && state.doc.lineAt(from).number === line)?.fix ?? undefined;
}

export function applyFix(view: EditorView, fix: PlacedFix) {
  view.dispatch({ changes: fix, selection: { anchor: fix.from + fix.insert.length }, userEvent: "input.fix" });
  view.focus();
}

const SIGNS: Record<Mark, string> = { error: "✗", warning: "▲", unsupported: "▲" };

/** The sentences of one line, below it. */
class Sentences extends WidgetType {
  constructor(readonly problems: PlacedProblem[]) {
    super();
  }
  override eq(other: Sentences) {
    const said = (sentences: Sentences) => sentences.problems.map((p) => [telling(p), p.fix && [p.fix.from, p.fix.insert]]);
    return JSON.stringify(said(this)) === JSON.stringify(said(other));
  }
  override toDOM(view: EditorView) {
    // The editor measures it without a margin, so the room around it is in an element of its own.
    const around = document.createElement("div");
    around.className = "problem-room";
    const box = around.appendChild(document.createElement("div"));
    box.className = `problem-box ${this.problems[0]!.kind}`;
    for (const { words, kind, fix } of this.problems) {
      const line = box.appendChild(document.createElement("p"));
      const sign = line.appendChild(document.createElement("span"));
      sign.className = `problem-sign ${kind}`;
      sign.textContent = SIGNS[kind];
      line.append(words);
      if (!fix) continue;
      const button = line.appendChild(document.createElement("button"));
      button.type = "button";
      button.textContent = "Fix";
      button.addEventListener("click", () => applyFix(view, fix));
    }
    return around;
  }
}

const ORDER: Mark[] = ["error", "warning", "unsupported"];

function problemMarks(state: EditorState): DecorationSet {
  const { problems, told } = foundIn(state);
  const lines = new Map<number, PlacedProblem[]>();
  const marks = problems.map((problem) => {
    const line = state.doc.lineAt(problem.from);
    const here = lines.get(line.to) ?? lines.set(line.to, []).get(line.to)!;
    const said = told.has(telling(problem)) && !here.some((other) => telling(other) === telling(problem));
    if (said) here.push(problem);
    // Of a step only the first line is marked: a whole block under a wavy line can't be read.
    const from = problem.from + (/^\s*/.exec(state.doc.sliceString(problem.from, line.to))?.[0].length ?? 0);
    const to = Math.min(problem.to, line.to);
    return to > from ? [Decoration.mark({ class: `problem-mark ${problem.kind}` }).range(from, to)] : [];
  });
  const boxes = Array.from(lines).flatMap(([to, here]) => {
    here.sort((a, b) => ORDER.indexOf(a.kind) - ORDER.indexOf(b.kind));
    return here.length === 0 ? [] : [Decoration.widget({ widget: new Sentences(here), block: true, side: 1 }).range(to)];
  });
  return Decoration.set([...marks.flat(), ...boxes], true);
}

/** The lines of the selected step; of a step with others in it, those before the first one. */
function selectedLines(state: EditorState): number[] {
  const { steps, selected } = foundIn(state);
  const step = selected === null ? undefined : steps.find(({ id }) => id === selected);
  if (!step) return [];
  const first = state.doc.lineAt(step.from).number;
  const last = state.doc.lineAt(Math.max(step.from, step.headTo)).number;
  return Array.from({ length: last - first + 1 }, (_, index) => state.doc.line(first + index).from);
}

const lineOfStep = Decoration.line({ class: "step-line" });
const numberOfStep = new (class extends GutterMarker {
  override elementClass = "step-line";
})();

export const foundInText = [
  foundField,
  EditorView.decorations.compute([foundField], problemMarks),
  EditorView.decorations.compute([foundField], (state) =>
    Decoration.set(selectedLines(state).map((from) => lineOfStep.range(from))),
  ),
  gutterLineClass.compute([foundField], (state) => RangeSet.of(selectedLines(state).map((from) => numberOfStep.range(from)))),
];
