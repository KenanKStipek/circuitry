import type { Completion, CompletionContext, CompletionResult } from "@codemirror/autocomplete";
import { syntaxTree } from "@codemirror/language";
import type { Text } from "@codemirror/state";
import type { KeyValue_Serialize } from "../core/bindings";
import type { Inspection, LastRun, Vocabulary } from "../core/core";
import { quoted } from "../flow/decision-words";
import { foundIn, stepAt } from "./found";
import { lastOf } from "./last-run";
import { allSteps, statePathsFor, type StatePath } from "./steps";

/** A line `  - key: value`: where its key begins, and what it is. */
type Line = { indent: number; item: boolean; key: string | null; value: string; empty: boolean };

function lineOf(text: string): Line {
  const [, spaces = "", dashes = "", rest = ""] = /^(\s*)((?:- +|-$)*)(.*)$/.exec(text) ?? [];
  const [, key = null, value = ""] = /^([\w-]+):(?:\s+(.*))?$/.exec(rest) ?? [];
  return { indent: spaces.length + dashes.length, item: dashes !== "", key, value, empty: rest === "" || rest.startsWith("#") };
}

/** Which keys fit at a place in a document, and which it has there already. */
export type Around = { keys: string; has: string[]; key: string | null };

/**
 * Looks for the keys above by their indentation. This also works in a text that is only half
 * written, which is when one wants to know.
 */
export function aroundOf(text: Text, place: number, vocabulary: Vocabulary): Around | null {
  const here = text.lineAt(place);
  const own = lineOf(here.text);
  const at = (number: number) => lineOf(text.line(number).text);

  /** The keys beside the line `number` at this indentation, in the same item. */
  const beside = (number: number, indent: number, item: boolean): Line[] => {
    const lines: Line[] = [];
    for (let up = number - 1; !item && up >= 1; up--) {
      const line = at(up);
      if (line.empty && !line.item) continue;
      if (line.indent < indent) break;
      if (line.indent === indent) lines.push(line);
      if (line.indent === indent && line.item) break;
    }
    for (let down = number + 1; down <= text.lines; down++) {
      const line = at(down);
      if (line.empty && !line.item) continue;
      if (line.indent < indent || (line.indent === indent && line.item)) break;
      if (line.indent === indent) lines.push(line);
    }
    return lines;
  };

  // From the inside to the outside: the key whose value the lines are in, and the type beside it.
  const path: { key: string; type: string | null }[] = [];
  let { indent } = own;
  for (let up = here.number; up > 1 && indent > 0;) {
    up--;
    const line = at(up);
    if (line.key === null || line.indent >= indent) continue;
    indent = line.indent;
    const type = [line, ...beside(up, indent, line.item)].find(({ key }) => key === "type")?.value ?? null;
    path.unshift({ key: line.key, type });
  }

  const typed = (keys: string, type: string | null) => (keys === "step" && type && vocabulary[type] ? type : keys);
  let keys = "document";
  for (const { key, type } of path) {
    const next = vocabulary[typed(keys, type)]?.find(({ name }) => name === key)?.keys;
    if (!next) return null;
    keys = next;
  }
  const others = beside(here.number, own.indent, own.item);
  const type = [own, ...others].find(({ key }) => key === "type")?.value ?? null;
  return { keys: typed(keys, type), has: others.flatMap(({ key }) => key ?? []), key: own.key };
}

/** So much of a value is beside its path. */
const DETAIL = 44;
const cut = (text: string) => (text.length > DETAIL ? `${text.slice(0, DETAIL - 1).trimEnd()}…` : text);

const valueOption = ({ text, about }: KeyValue_Serialize): Completion => ({
  label: text,
  type: "value",
  ...(about ? { info: about } : {}),
});

const inText = (name: string) => name === "BlockLiteralContent" || name === "QuotedLiteral";

/** What one can write here: a key, one of its values, or the path of something in the state. */
export function completions(
  vocabulary: () => Vocabulary,
  inspection: () => Inspection | null,
  lastRun: () => LastRun | null = () => null,
) {
  /** What a step held in the latest run, or else what kind it is. */
  const detailOf = ({ step: id, about }: StatePath) => {
    const step = allSteps(inspection()?.outline.steps ?? []).find(({ step }) => step.document_path === id)?.step;
    const value = step && lastOf(lastRun(), step)?.value;
    return value ? cut(quoted(value)) : about;
  };
  const paths = (context: CompletionContext): CompletionResult | null => {
    const { state, pos } = context;
    const line = state.doc.lineAt(pos);
    const before = line.text.slice(0, pos - line.from);
    const inTemplate = /\{\{[{#^&/]?\s*([\w.]*)$/.exec(before);
    const inExpression =
      /^\s*(?:- +)?expr:.*?([\w.]*)$/.exec(before) ?? (inMultilineExpression(context) ? /([\w.]*)$/.exec(before) : null);
    const found = inTemplate ?? inExpression;
    if (!found || (!inTemplate && !found[1] && !context.explicit)) return null;
    const outline = inspection()?.outline;
    const here = stepAt(foundIn(state).steps, pos, state.doc)?.id ?? null;
    const steps = outline ? statePathsFor(outline, here) : [];
    const inputs = new Map((inspection()?.inputs ?? []).map(({ name, description, type }) => [name, { description, type }]));
    const options: Completion[] = [
      ...steps.map((path) => ({ label: path.path, detail: detailOf(path), type: "path" })),
      ...Array.from(inputs, ([name, { description, type }]) => ({
        label: `input.${name}`,
        detail: type ?? "input",
        type: "path",
        ...(description ? { info: description } : {}),
      })),
    ];
    return { from: pos - found[1]!.length, options, validFor: /^[\w.]*$/ };
  };

  const keysAndValues = (context: CompletionContext): CompletionResult | null => {
    const { state, pos } = context;
    const line = state.doc.lineAt(pos);
    const before = line.text.slice(0, pos - line.from);
    if (inText(syntaxTree(state).resolveInner(pos, -1).name)) return null;
    const value = /^\s*(?:- +)*[\w-]+:\s+([\w-]*)$/.exec(before);
    const key = /^\s*(?:- +)*([\w-]*)$/.exec(before);
    if ((!value && !key) || (key && !key[1] && !context.explicit)) return null;
    const around = aroundOf(state.doc, pos, vocabulary());
    const known = around && vocabulary()[around.keys];
    if (!known) return null;
    if (value) {
      const values = known.find(({ name }) => name === around.key)?.values ?? [];
      if (values.length === 0) return null;
      return { from: pos - value[1]!.length, options: values.map(valueOption), validFor: /^[\w-]*$/ };
    }
    const hasValue = /^[\w-]*:/.test(line.text.slice(pos - line.from));
    const options = known
      .filter(({ name }) => !around.has.includes(name))
      .map(({ name, about, required }): Completion => ({
        label: name,
        type: "key",
        boost: required ? 2 : 0,
        ...(hasValue ? {} : { apply: `${name}: ` }),
        ...(required ? { detail: "required" } : {}),
        ...(about ? { info: about } : {}),
      }));
    return { from: pos - key![1]!.length, options, validFor: /^[\w-]*$/ };
  };

  return (context: CompletionContext) => paths(context) ?? keysAndValues(context);
}

/** Whether the place is in the lines of `expr: |`. */
function inMultilineExpression({ state, pos }: CompletionContext): boolean {
  const node = syntaxTree(state).resolveInner(pos, -1);
  const pair = node.name === "BlockLiteralContent" ? node.parent?.parent : null;
  const key = pair?.getChild("Key");
  return key ? state.sliceDoc(key.from, key.to) === "expr" : false;
}
