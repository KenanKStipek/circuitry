import { acceptCompletion, currentCompletions, setSelectedCompletion, startCompletion } from "@codemirror/autocomplete";
import { insertNewlineAndIndent } from "@codemirror/commands";
import { EditorView } from "@codemirror/view";
import { afterEach, describe, expect, it } from "vitest";
import type { Vocabulary } from "../core/core";
import recorded from "../core/recorded-vocabulary.json";
import { editorFor } from "./editor";

const parts = {
  vocabulary: () => recorded.vocabulary as Vocabulary,
  inspection: () => null,
  lastRun: () => null,
  onGoTo: () => {},
};
let view: EditorView | undefined;
afterEach(() => view?.destroy());

/** The editor of a file, with the cursor at the `¦` in its text. */
function open(path: string, text: string): EditorView {
  const state = editorFor(path, "document", text.replace("¦", ""), parts);
  view = new EditorView({ state, parent: document.body });
  view.dispatch({ selection: { anchor: text.indexOf("¦") } });
  return view;
}

/** The text after somebody has asked for what fits, and taken `name`. */
async function taken(path: string, text: string, name: string): Promise<string> {
  const view = open(path, text);
  startCompletion(view);
  const names = () => currentCompletions(view.state).map(({ label }) => label);
  await expect.poll(names).toContain(name);
  view.dispatch({ effects: setSelectedCompletion(names().indexOf(name)) });
  // For a moment a new list takes nothing.
  await expect.poll(() => acceptCompletion(view)).toBe(true);
  const result = view.state.doc.toString();
  view.destroy();
  return result;
}

describe("what is taken in a JSON file", () => {
  const step = (provider: string, params: string) =>
    `{"effects": [{"type": "tool", "provider": "${provider}", "params": {${params}}}]}`;
  const paramsOf = (text: string) => (JSON.parse(text) as { effects: { params: unknown }[] }).effects[0]!.params;

  it("has quotes around names, one on each side", async () => {
    for (const key of ["¦", '"¦"', '"¦', '"mo¦"', '"mo¦', "mo¦"]) {
      const text = await taken("a.json", step("notion", key), "mode");
      expect(text, key).toBe(step("notion", '"mode": '));
      const whole = await taken("a.json", text.replace(": }", ": ¦}"), "create_page");
      expect(paramsOf(whole)).toEqual({ mode: "create_page" });
    }
    for (const key of ['"¦": "search"', '"mo¦": "search"', '"mo¦de": "search"', '¦: "search"'])
      expect(paramsOf(await taken("a.json", step("notion", key), "mode")), key).toEqual({ mode: "search" });
  });

  it("has quotes around texts, one on each side", async () => {
    for (const value of ["¦", "se¦", '"¦"', '"se¦"', '"se¦arch"', '"se¦']) {
      const text = await taken("a.json", step("notion", `"mode": ${value}, "query": "x"`), "search");
      expect(paramsOf(text), value).toEqual({ mode: "search", query: "x" });
    }
    expect(paramsOf(await taken("a.json", step("tar", '"compression": ¦'), '""'))).toEqual({ compression: "" });
    expect(paramsOf(await taken("a.json", step("regex", '"flags": ["A¦"]'), "ASCII"))).toEqual({ flags: ["ASCII"] });
  });

  it("has none around a number, true and false", async () => {
    for (const value of ["¦", '"¦"']) {
      expect(paramsOf(await taken("a.JSON", step("uuid", `"version": ${value}`), "5"))).toEqual({ version: 5 });
      expect(paramsOf(await taken("a.json", step("ask", `"other": ${value}`), "false"))).toEqual({ other: false });
    }
  });

  it("is as before in a YAML file", async () => {
    const text = "effects:\n  - {type: tool, provider: notion, params: {¦}}\n";
    expect(await taken("a.yml", text, "mode")).toBe(text.replace("¦", "mode: "));
  });
});

describe("a new line", () => {
  const after = (text: string, path = "a.yml") => {
    const view = open(path, text);
    insertNewlineAndIndent(view);
    const line = view.state.doc.lineAt(view.state.selection.main.head);
    return view.state.selection.main.head - line.from;
  };

  it("is two columns further in after a key without a value", () => {
    expect(after("effects:¦")).toBe(2);
    expect(after("effects:\n  - type: tool\n    params:¦")).toBe(6);
    expect(after("effects:\n  - type: tool\n    params:  # of the tool¦\n    name: x\n")).toBe(6);
    expect(after("effects:\n  - params: ¦\n    type: tool\n")).toBe(6);
    expect(after("effects:\n  - type: tool\n    params:\n      properties:\n        Due date:¦\n")).toBe(10);
  });

  it("stays where it is after anything else", () => {
    expect(after("effects:\n  - type: tool¦\n")).toBe(4);
    expect(after('effects:\n  - type: tool\n    prompt: ""¦\n')).toBe(4);
    expect(after("effects:\n  - type: prompt\n    template: |\n      The steps:¦\n")).toBe(6);
    expect(after("effects:\n  - type: prompt\n    template: |\n      The steps:¦\n      more\n")).toBe(6);
    expect(after("effects:\n  # the steps:¦\n")).toBe(2);
    // In braces it was right before.
    expect(after("effects:\n  - type: tool\n    params: {\n      mode:¦\n    }\n")).toBe(6);
  });
});
