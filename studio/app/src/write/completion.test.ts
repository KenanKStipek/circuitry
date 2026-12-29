import { CompletionContext, type Completion } from "@codemirror/autocomplete";
import { yaml } from "@codemirror/lang-yaml";
import { EditorState } from "@codemirror/state";
import { describe, expect, it } from "vitest";
import type { Vocabulary } from "../core/core";
import recorded from "../core/recorded-vocabulary.json";
import { aroundOf, completions } from "./completion";

const vocabulary = recorded.vocabulary as Vocabulary;
const language = yaml();

/** An editor with a text, and the place of the `¦` in it. */
function editorAt(text: string) {
  expect(text.split("¦")).toHaveLength(2);
  return { state: EditorState.create({ doc: text.replace("¦", ""), extensions: language }), place: text.indexOf("¦") };
}

/** What fits at the `¦` in a text. */
function at(text: string) {
  const { state, place } = editorAt(text);
  const around = aroundOf(state.doc, place, vocabulary);
  return around && { keys: around.keys, has: around.others.map(({ key }) => key), key: around.key?.name ?? null };
}

/** What is offered at the `¦` in a text, in the order of the list, when somebody asks for it. */
function offered(text: string): readonly Completion[] {
  const { state, place } = editorAt(text);
  const complete = completions(
    () => vocabulary,
    () => null,
  );
  const options = complete(new CompletionContext(state, place, true))?.options ?? [];
  const order = (option: Completion) => option.sortText ?? option.label;
  return options.toSorted((a, b) => (b.boost ?? 0) - (a.boost ?? 0) || order(a).localeCompare(order(b)));
}
const labels = (text: string) => offered(text).map(({ label }) => label);
const detailOf = (text: string, name: string) => offered(text).find(({ label }) => label === name)?.detail;

/** A step with a tool, with its parameters in lines and in braces: closed, open, and all of the step in braces. */
function inEachStyle(provider: string, params: string[]): [string, string][] {
  const braces = `{${params.join(", ")}`;
  const lines = params.map((param) => `      ${param}\n`).join("");
  const next = "    name: x\n  - type: prompt\n    template: hi\n";
  return [
    ["lines", `effects:\n  - type: tool\n    provider: ${provider}\n    params:\n${lines}${next}`],
    ["braces", `effects:\n  - type: tool\n    provider: ${provider}\n    params: ${braces}}\n${next}`],
    ["open braces", `effects:\n  - type: tool\n    provider: ${provider}\n    params: ${braces}\n${next}`],
    ["a step in braces", `effects:\n  - {type: tool, params: ${braces}}, provider: ${provider}}\n  - type: prompt\n`],
    ["a step in open braces", `effects:\n  - {type: tool, provider: ${provider}, params: ${braces}\n  - type: prompt\n`],
  ];
}

describe("the keys that fit at a place", () => {
  it("are those of the document at its edge", () => {
    expect(at("name: x\n¦\neffects:\n  - type: prompt\n")).toMatchObject({ keys: "document", has: ["name", "effects"] });
  });

  it("are those of the step's type, wherever it says it", () => {
    expect(at("effects:\n  - type: loop\n    ¦\n    name: x\n")).toMatchObject({ keys: "loop", has: ["type", "name"] });
    expect(at("effects:\n  - ¦\n    type: tool\n")).toMatchObject({ keys: "tool", has: ["type"] });
    expect(at("effects:\n  - ¦\n  - type: tool\n")).toMatchObject({ keys: "step", has: [] });
    expect(at("effects:\n  - {name: x, ¦, type: loop}\n")).toMatchObject({ keys: "loop", has: ["name", "type"] });
    expect(at('{"effects": [{"type": "loop", ¦}]}')).toMatchObject({ keys: "loop", has: ["type"] });
  });

  it("are those of what the lines are in", () => {
    const loop = "effects:\n  - type: loop\n    while:\n      mode: cel\n      ¦\n    body:\n      - type: prompt\n        mo\n";
    expect(at(loop)).toMatchObject({ keys: "loop.while", has: ["mode"] });
    expect(at(loop.replace("¦", "").replace("mo\n", "mo¦\n"))).toMatchObject({ keys: "prompt", has: ["type"] });
    expect(at("effects:\n  - type: loop\n    while:\n      mode: ¦\n")).toMatchObject({ keys: "loop.while", key: "mode" });
    expect(at("effects:\n  - type: loop\n    while: {mode: ¦\n    body:\n")).toMatchObject({ keys: "loop.while", key: "mode" });
  });

  it("aren't guessed under a key that takes anything", () => {
    expect(at("effects:\n  - type: prompt\n    inputs:\n      ¦\n")).toBeNull();
    expect(at("effects:\n  - type: prompt\n    params:\n      ¦\n")).toBeNull();
  });
});

describe("the tools that a step can name", () => {
  it("are all offered, each with what it does", () => {
    for (const text of ["effects:\n  - type: tool\n    provider: ¦\n", "effects:\n  - {type: tool, provider: ¦}\n"]) {
      const tools = offered(text);
      expect(tools.length).toBeGreaterThan(70);
      expect(tools.find(({ label }) => label === "notion")).toMatchObject({ info: "Reads and writes Notion." });
      expect(tools.every(({ info }) => info)).toBe(true);
    }
  });

  it("say when only cof has them", () => {
    const tools = "effects:\n  - type: tool\n    provider: ¦\n";
    expect(detailOf(tools, "notion")).toBe("only in cof");
    expect(detailOf(tools, "fs")).toBeUndefined();
    const names = labels(tools);
    expect(names).toEqual(names.toSorted((a, b) => a.localeCompare(b)));
  });

  it("aren't offered to a step of another type", () => {
    expect(offered("effects:\n  - type: prompt\n    provider: ¦\n")).toEqual([]);
  });
});

describe("a tool's parameters", () => {
  it("are offered without those that are there: the needed ones, those of the mode, then the rest", () => {
    for (const [style, text] of inEachStyle("notion", ["mode: create_page", "¦"])) {
      const [needed, rest] = [
        ["parent_id", "data_source_id", "properties"],
        ["database_id", "page_id", "query", "filter", "sorts", "page_size"],
      ];
      expect(labels(text), style).toEqual([...needed, "max_output_mb", ...rest]);
      expect(detailOf(text, "properties"), style).toBe("required · mapping");
      expect(detailOf(text, "parent_id"), style).toBe("required, or data_source_id · text");
      expect(detailOf(text, "page_size"), style).toBe("whole number · only in query_database and search");
    }
  });

  it("are those of the default mode when none is written", () => {
    for (const [style, text] of inEachStyle("notion", ["¦"])) {
      expect(labels(text).slice(0, 3), style).toEqual(["database_id", "data_source_id", "mode"]);
      expect(detailOf(text, "properties"), style).toBe("mapping · only in create_page");
    }
  });

  it("say what they do, and what counts without them", () => {
    const [size] = offered("effects:\n  - type: tool\n    provider: notion\n    params:\n      page_s¦\n").filter(
      ({ label }) => label === "page_size",
    );
    expect(size).toMatchObject({ info: "How many to give at most; Notion allows 100.\nDefault: 100", apply: "page_size: " });
  });

  it("are found when more of them follow, and for a mode in capitals", () => {
    for (const [style, text] of inEachStyle("fs", ["mode: READ", "¦", "path: a.txt"])) {
      expect(labels(text), style).not.toContain("mode");
      // On the lines after open braces is something else, but this is on the same.
      expect(labels(text), style).not.toContain("path");
      expect(detailOf(text, "encoding"), style).toBe("text");
    }
  });

  it("aren't called required where only the run says it", () => {
    for (const [style, text] of inEachStyle("notion", ['mode: "{{input.mode}}"', "¦"]))
      expect(detailOf(text, "properties"), style).toBe("mapping · only in create_page");
    const text = "effects:\n  - type: tool\n    provider: fs\n    params_json: '{{input.all}}'\n    params:\n      ¦\n";
    expect(detailOf(text, "path")).toBe("text");
  });

  it("can stand beside `params` instead", () => {
    const step = "effects:\n  - type: tool\n    provider: systemone\n    params: {¦}\n";
    expect(detailOf(step, "model")).toBe("required · text");
    expect(detailOf(`${step}    model: jepa\n`, "model")).toBe("text");
  });

  it("say what they go with", () => {
    for (const [style, text] of inEachStyle("uuid", ["version: 5", "¦"])) {
      expect(detailOf(text, "namespace"), style).toBe("required · text");
      // The step has a `name`, too, on the line after the braces.
      expect(detailOf(text, "name"), style).toBe("required · text");
    }
    for (const [style, text] of inEachStyle("uuid", ['version: "{{input.version}}"', "¦"]))
      expect(detailOf(text, "namespace"), style).toBe("text");
    for (const [style, text] of inEachStyle("uuid", ["¦"]))
      expect(detailOf(text, "namespace"), style).toBe("text · only when version is 5");
    for (const [style, text] of inEachStyle("ask", ["fields: {}", "¦"])) {
      expect(detailOf(text, "question"), style).toBe("text · not with fields");
      expect(detailOf(text, "options"), style).toBe("list · only with question");
    }
  });

  it("are required in some of the modes that they count in, or one of several, or each of several", () => {
    for (const [style, text] of inEachStyle("json", ["mode: parse", "¦"]))
      expect(detailOf(text, "input"), style).toBe("required · anything");
    for (const [style, text] of inEachStyle("json", ["mode: stringify", "¦"]))
      expect(detailOf(text, "input"), style).toBe("anything");
    for (const [style, text] of inEachStyle("vector_search", ["mode: delete", "¦"]))
      expect(detailOf(text, "where"), style).toBe("required, or ids_to_delete · mapping");
    for (const [style, text] of inEachStyle("vector_search", ["mode: delete", "ids_to_delete: [a]", "¦"]))
      expect(detailOf(text, "where"), style).toBe("mapping");
  });

  it("don't take the place of another while they are false", () => {
    for (const [style, text] of inEachStyle("weather", ["json: false", "¦"]))
      expect(detailOf(text, "format"), style).toBe("text");
    for (const [style, text] of inEachStyle("weather", ["json: true", "¦"]))
      expect(detailOf(text, "format"), style).toBe("text · not with json");
    for (const [style, text] of inEachStyle("weather", ["format: j1", "¦"]))
      expect(detailOf(text, "json"), style).toBe("true or false · not with format");
  });

  it("are found wherever the step names its tool, and however it is written", () => {
    const step = (params: string, provider: string) =>
      `effects:\n  - type: tool\n    params:${params}\n    provider: ${provider}\n`;
    for (const params of ["\n      ¦", " {¦}", " {¦"]) {
      for (const provider of ["7z", '"7z"', "'7Z'", '" 7z "', "7z  # packs"])
        expect(labels(step(params, provider)), params + provider).toContain("args");
    }
  });

  it("aren't offered without a tool that is known", () => {
    for (const params of ["\n      ¦", " {¦}", " {¦"]) {
      const step = (keys: string) => `effects:\n  - name: x\n    ${keys}\n    params:${params}\n`;
      expect(offered(step("type: tool"))).toEqual([]);
      expect(offered(step("type: tool\n    provider:"))).toEqual([]);
      expect(offered(step("type: tool\n    provider: my_own"))).toEqual([]);
      expect(offered(step("provider: fs"))).toEqual([]);
      expect(offered(step("type: prompt\n    provider: fs"))).toEqual([]);
      expect(offered(step("type: constructor\n    provider: constructor"))).toEqual([]);
    }
  });

  it("aren't offered in a parameter that is called `params` itself", () => {
    for (const inner of ["params:\n        ¦", "params: {¦", "params: {page: 2, ¦}"])
      expect(offered(`effects:\n  - type: tool\n    provider: http\n    params:\n      ${inner}\n`), inner).toEqual([]);
    expect(offered("effects:\n  - {type: tool, provider: http, params: {url: x, params: {¦}}}\n")).toEqual([]);
  });

  it("are found after braces that somebody forgot to close", () => {
    const text =
      "effects:\n  - type: tool\n    provider: fs\n    params: {mode: read,\n" +
      "  - type: loop\n    body:\n      - type: tool\n        provider: notion\n        params:";
    expect(labels(`${text}\n          ¦\n`)).toContain("database_id");
    expect(labels(`${text} {¦}\n`)).toContain("database_id");
  });

  it("are found in braces over several lines", () => {
    const text = "effects:\n  - type: tool\n    provider: fs\n    params: {\n      mode: read,\n      ¦";
    for (const end of ["", "\n    }\n", ",\n      path: x}\n"]) expect(labels(text + end), end).toContain("encoding");
    expect(labels(`${text},\n      path: x}\n`)).not.toContain("path");
    const step = "effects:\n  - {type: tool, params: {\n      mode: read, ¦\n  }, provider: fs}\n";
    expect(labels(step)).toContain("encoding");
  });

  it("aren't taken from the lines after braces that are still open", () => {
    const text =
      "effects:\n  - type: tool\n    provider: uuid\n    params: {version: 5, ¦\n    description: Gives it a name, hex, count\n";
    expect(labels(text)).toEqual(expect.arrayContaining(["name", "hex", "count"]));
  });

  it("aren't offered after the braces", () => {
    for (const [style, text] of inEachStyle("fs", ["mode: read"]))
      if (text.includes("read}")) expect(offered(text.replace("read}", "read}¦")), style).toEqual([]);
  });

  it("aren't offered in a comment or a text", () => {
    const step = "effects:\n  - type: tool\n    provider: fs\n    params: {mode: read, ";
    for (const text of ['path: "a, ¦"}', "path: a # b, ¦\n  }"]) expect(offered(step + text)).toEqual([]);
  });
});

describe("the values of a parameter", () => {
  it("are offered, each mode with what it does", () => {
    for (const [style, text] of inEachStyle("notion", ["mode: ¦"])) {
      expect(labels(text), style).toEqual(["create_page", "get_page", "query_database", "search"]);
      const [create, , query] = offered(text);
      expect(create, style).toMatchObject({ info: "Adds a row to a database." });
      expect(query, style).toMatchObject({ detail: "default" });
    }
  });

  it("can have a dot or a slash, or be an empty text, a number, or true and false", () => {
    for (const [style, text] of inEachStyle("email_smtp", ["content_type: text/h¦"]))
      expect(labels(text), style).toContain("text/html");
    for (const [style, text] of inEachStyle("tar", ["compression: ¦"])) expect(labels(text), style).toContain('""');
    for (const [style, text] of inEachStyle("uuid", ["version: ¦"])) expect(labels(text), style).toEqual(["1", "4", "5"]);
    for (const [style, text] of inEachStyle("ask", ["other: ¦"])) expect(labels(text), style).toEqual(["false", "true"]);
  });

  it("stay offered while one of them is typed", () => {
    const { state, place } = editorAt("effects:\n  - type: tool\n    provider: email_smtp\n    params: {content_type: ¦}\n");
    const complete = completions(
      () => vocabulary,
      () => null,
    );
    const found = complete(new CompletionContext(state, place, false));
    expect("text/html").toMatch(found!.validFor as RegExp);
    expect("text/html, ").not.toMatch(found!.validFor as RegExp);
  });

  it("of a list are for what is in it", () => {
    const step = "effects:\n  - type: tool\n    provider: regex\n    params:";
    const inList = [" {flags: [¦]}", " {flags: [ASCII, ¦", " {flags: [D¦", "\n      flags: [¦]", "\n      flags:\n        - ¦"];
    for (const flags of inList) expect(labels(step + flags), flags).toContain("DOTALL");
    for (const flags of [" {flags: ¦}", "\n      flags: ¦"]) expect(offered(step + flags), flags).toEqual([]);
  });

  it("aren't offered right after the colon, where they would become one word with the key", () => {
    for (const [style, text] of inEachStyle("fs", ["mode:¦"])) expect(offered(text), style).toEqual([]);
  });
});

describe("what is in a parameter", () => {
  const fields = ["question", "type", "options"];

  it("is offered under the names that the document gives", () => {
    const ask = "effects:\n  - type: tool\n    provider: ask\n    params:";
    for (const text of ["\n      fields:\n        what:\n          ¦", " {fields: {what: {¦}}}", " {fields: {what: {¦"])
      expect(labels(ask + text), text).toEqual(expect.arrayContaining(fields));
    for (const text of ["\n      fields:\n        ¦", " {fields: {¦}}", " {fields: {¦", " {fields: {wh¦"])
      expect(offered(ask + text), text).toEqual([]);
    for (const text of ["\n      fields:\n        what:\n          type: ¦", " {fields: {what: {type: ¦}}}"])
      expect(labels(ask + text), text).toContain("integer");
  });

  it("is offered in the items of a list", () => {
    const ask = "effects:\n  - type: tool\n    provider: ask\n    params:";
    for (const text of [
      "\n      options:\n        - value: 1\n          ¦",
      "\n      options:\n        - {value: 1, ¦",
      " {options: [{value: 1, ¦}]}",
      " {options: [{value: 1, ¦",
      " {fields: {what: {options: [{value: 1, ¦",
    ])
      expect(labels(ask + text), text).toEqual(["label", "description", "preview"]);
    expect(detailOf(`${ask} {options: [{¦`, "value")).toBe("required · anything");
  });
});
