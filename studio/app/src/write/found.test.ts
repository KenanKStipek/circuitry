import type { EditorState, TransactionSpec } from "@codemirror/state";
import { EditorView, type WidgetType } from "@codemirror/view";
import { describe, expect, it } from "vitest";
import type { Inspection, Step } from "../core/core";
import { recorded } from "../test/recorded";
import { editorFor } from "./editor";
import { applyFix, fixHere, foundIn, nextProblem, setInspection } from "./found";

const parts = { vocabulary: () => ({}), inspection: () => null, lastRun: () => null, onGoTo: () => {} };

/** A document in the editor, once the core has read it. */
function written(name: string, settled = true) {
  const { text, inspection } = recorded(name);
  return after(editorFor("issue.yml", "document", text, parts), found(inspection, settled));
}
const found = (inspection: Inspection, settled = true): TransactionSpec => ({
  effects: setInspection.of({ inspection, settled }),
});
const after = (state: EditorState, spec: TransactionSpec) => state.update(spec).state;
const placeIn = (state: EditorState, words: string) => state.doc.toString().indexOf(words);
const textOf = (state: EditorState, { from, to }: { from: number; to: number }) => state.sliceDoc(from, to);
const stepIn = (state: EditorState, id: string) => foundIn(state).steps.find((step) => step.id === id)!;
/** The sentences below the lines, also of those that aren't on screen. */
function sentences(state: EditorState) {
  const view = new EditorView({ state });
  const found: string[] = [];
  for (const decorations of state.facet(EditorView.decorations)) {
    if (typeof decorations === "function") continue;
    decorations.between(0, state.doc.length, (_from, _to, { spec }) => {
      if (spec.widget) found.push((spec.widget as WidgetType).toDOM(view).textContent);
    });
  }
  view.destroy();
  return found;
}

const PATCH = "effects[1].then[0].body[0]";
const REVIEW = "effects[1].then[0].body[1]";

describe("a step in the text", () => {
  it("has its own lines, and those before its first inner step", () => {
    const state = written("issue");
    expect(textOf(state, stepIn(state, PATCH))).toMatch(
      /^type: prompt\n +name: patch\n[\s\S]*prime\.fix\.prev\.review\.value}}$/,
    );
    const loop = stepIn(state, "effects[1].then[0]");
    expect(textOf(state, { from: loop.from, to: loop.headTo })).toMatch(/^type: loop\n +name: fix\n[\s\S]*\n +body:$/);
  });

  it("goes along with what is typed before it and in it", () => {
    let state = written("issue");
    state = after(state, { changes: { from: 0, insert: "# one more line\n" } });
    state = after(state, { changes: { from: placeIn(state, "Patch this."), insert: "Please. " } });
    expect(textOf(state, stepIn(state, PATCH))).toMatch(/^type: prompt\n +name: patch\n[\s\S]*Please\. Patch this\.[\s\S]*}}$/);
    expect(textOf(state, stepIn(state, REVIEW))).toMatch(/^type: prompt\n +name: review\n/);
  });

  it("is selected by the cursor in its lines", () => {
    const state = written("issue");
    const at = (words: string) => foundIn(after(state, { selection: { anchor: placeIn(state, words) } })).selected;
    expect(foundIn(state).selected).toBeNull();
    expect(at("name: patch")).toBe(PATCH);
    expect(at("Ask for one change")).toBe(REVIEW);
    expect(at("max_iterations: 5")).toBe("effects[1].then[0]");
    expect(at("# issue.yml")).toBeNull();
    // Before the dash of its first line one is in the step too.
    expect(at("  - type: yield")).toBe("effects[0]");
  });

  it("stays selected when a step before it is new, and its id is another one", () => {
    let state = written("else-ladder");
    const { inspection, text } = recorded("else-ladder");
    const step = foundIn(state).steps[0]!;
    state = after(state, { selection: { anchor: step.from } });
    expect(foundIn(state).selected).toBe("effects[0]");
    const first = placeIn(state, "  - ");
    const more = "  - {type: yield, name: new}\n";
    state = after(state, { changes: { from: first, insert: more } });
    const line = text.slice(0, first).split("\n").length - 1;
    const now = JSON.parse(JSON.stringify(inspection).replaceAll("effects[0]", "effects[1]"), (key, value) =>
      key === "line" && value >= line ? value + 1 : value,
    ) as Inspection;
    state = after(state, found(now));
    expect(foundIn(state).selected).toBe("effects[1]");
  });
});

describe("a problem", () => {
  it("is told below its line, without the place that one sees, and goes along", () => {
    let state = written("a misspelt key");
    const [box] = sentences(state);
    expect(box).toBe(
      "✗unknown key 'max_iteratoins' on a 'reflector' effect — did you mean 'max_iterations'? As written it is ignored.Fix",
    );
    state = after(state, { changes: { from: 0, insert: "#\n#\n" } });
    expect(textOf(state, foundIn(state).problems[0]!)).toBe("max_iteratoins");
  });

  it("waits for a pause in the line where one types, and not in the others", () => {
    const { text, inspection } = recorded("a misspelt key");
    const at = (words: string) => {
      const state = editorFor("issue.yml", "document", text, parts);
      return after(after(state, { selection: { anchor: text.indexOf(words) } }), found(inspection, false));
    };
    expect(sentences(at("name: goal"))).toHaveLength(1);
    let state = at("max_iteratoins");
    expect(sentences(state)).toHaveLength(0);
    state = after(state, found(inspection, true));
    expect(sentences(state)).toHaveLength(1);
    // Once it is told it stays, also after the next letter.
    state = after(state, found(inspection, false));
    expect(sentences(state)).toHaveLength(1);
  });

  it("that only the disk can tell stays until the next full check, and goes with its text", () => {
    const { text, inspection } = recorded("issue");
    const { problems } = recorded("a misspelt key").inspection;
    const step = inspection.outline.steps[0]!;
    const gone = { ...problems[0]!, message: "gone.md isn't there", needs_disk: true, span: step.span };
    const circle = { ...gone, message: "They use each other", span: null };
    const words = (state: EditorState) => foundIn(state).problems.map((problem) => problem.words);
    let state = after(editorFor("issue.yml", "document", text, parts), found({ ...inspection, problems: [gone, circle] }));
    state = after(state, { changes: { from: 0, insert: "# a line\n" } });
    state = after(state, found(inspection, false));
    expect(words(state)).toEqual([gone.message, circle.message]);
    expect(textOf(state, foundIn(state).problems[0]!)).toMatch(/^type: yield/);
    expect(foundIn(state).problems[1]).toMatchObject({ from: 0, to: 0 });
    expect(sentences(state)).toHaveLength(2);
    expect(words(after(state, found(inspection, true)))).toEqual([]);
    const { from, to } = foundIn(state).problems[0]!;
    state = after(after(state, { changes: { from, to } }), found(inspection, false));
    expect(words(state)).toEqual([circle.message]);
  });

  it("is gone to from the cursor on, and then from the start again", () => {
    let state = written("mistakes");
    const seen: number[] = [];
    for (let time = 0; time < 20; time++) {
      const { from } = nextProblem(state)!;
      if (seen.includes(from)) break;
      seen.push(from);
      state = after(state, { selection: { anchor: from } });
    }
    expect(seen.length).toBeGreaterThan(1);
    expect(seen).toEqual(seen.toSorted((a, b) => a - b));
    expect(nextProblem(state)!.from).toBe(seen[0]);
    expect(nextProblem(written("issue"))).toBeUndefined();
  });

  it("is put right by the check's own fix, wherever it is by now", () => {
    let state = written("a misspelt key");
    expect(fixHere(state)).toBeUndefined();
    state = after(state, { changes: { from: 0, insert: "# a line\n" } });
    state = after(state, { selection: { anchor: placeIn(state, "max_iteratoins") } });
    const view = new EditorView({ state, parent: document.body });
    expect(view.dom.querySelector(".problem-box button")?.textContent).toBe("Fix");
    applyFix(view, fixHere(state)!);
    expect(view.state.doc.toString()).toBe(`# a line\n${recorded("issue").text}`);
    view.destroy();
  });
});

describe("what only cof has", () => {
  it("is one short sentence where it is written", () => {
    const { inspection } = recorded("issue");
    const [first, second] = inspection.outline.steps;
    const at = (step: Step) => ({ message: "not shown", document_path: "", span: step.span });
    const unsupported: Inspection["unsupported"] = [
      { ...at(first!), kind: "tool", name: "pdf_extract" },
      { ...at(second!), kind: "adapter", name: "litellm" },
      { ...at(second!.steps[0]!), kind: "field", name: "plugins" },
    ];
    const state = after(written("issue"), found({ ...inspection, unsupported }));
    expect(sentences(state)).toEqual([
      "▲electricity doesn’t have pdf_extract yet: the document runs with cof",
      "▲litellm works only in cof",
      "▲plugins work only in cof",
    ]);
  });
});
