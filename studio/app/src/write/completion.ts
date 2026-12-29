import {
  insertCompletionText,
  pickedCompletion,
  type Completion,
  type CompletionContext,
  type CompletionResult,
} from "@codemirror/autocomplete";
import { syntaxTree } from "@codemirror/language";
import type { EditorState, Text } from "@codemirror/state";
import type { Key_Serialize as Key, KeyValue_Serialize } from "../core/bindings";
import type { Inspection, LastRun, Vocabulary } from "../core/core";
import { quoted } from "../flow/decision-words";
import { foundIn, stepAt } from "./found";
import { lastOf } from "./last-run";
import { allSteps, statePathsFor, type StatePath } from "./steps";
import { paramOption } from "./tool-params";
import { yamlPlace, type Entry } from "./yaml-place";

/** What can be written at a place in a document, and what is there already. */
export type Around = {
  /** The name of the set of keys that fit; none where something plain is written. */
  keys: string | null;
  /** The key whose value is written at the place. */
  key: Key | null;
  /** What the mapping has besides. */
  others: Entry[];
  /** What the step has that the place is in. */
  step: Entry[];
  typed: { what: "key" | "value"; from: number };
};

const valueIn = (entries: Entry[], name: string) => entries.find(({ key }) => key === name)?.value;
/** As the check compares names of tools and types. */
const asName = (text: string | undefined) => (text ?? "").trim().toLowerCase();

/** Goes from the document to the place, through the keys that the vocabulary has on the way. */
export function aroundOf(text: Text, place: number, vocabulary: Vocabulary): Around | null {
  const { mappings, typed } = yamlPlace(text, place);
  if (!typed) return null;
  const setOf = (name: string) => (Object.hasOwn(vocabulary, name) ? vocabulary[name] : undefined);
  let keys = "document";
  let step: Entry[] = [];
  for (let level = 0; level < mappings.length; level++) {
    const { own, others } = mappings[level]!;
    const all = own ? [own, ...others] : others;
    if (keys === "step") {
      const type = asName(valueIn(all, "type"));
      if (setOf(type)) keys = type;
      step = all;
    }
    const key: Key | null = setOf(keys)?.find(({ name }) => name === own?.key) ?? null;
    if (level === mappings.length - 1) return { keys, key: typed.what === "value" ? key : null, others, step, typed };
    const inside = keys === "tool" && own?.key === "params" ? `tool.params.${asName(valueIn(all, "provider"))}` : key?.keys;
    const next = mappings[level + 1]!;
    if (!inside && key?.list && next.item && !next.own && level + 2 === mappings.length)
      return { keys: null, key, others: [], step, typed: { ...typed, what: "value" } };
    if (!inside || !setOf(inside)) return null;
    // The names on the next level are the document's own: nothing is known of them.
    if (key?.param?.has_own_names && ++level === mappings.length - 1) return null;
    keys = inside;
  }
  return null;
}

/** So much of a value is beside its path. */
const DETAIL = 44;
const cut = (text: string) => (text.length > DETAIL ? `${text.slice(0, DETAIL - 1).trimEnd()}…` : text);

const inText = (name: string, isJson: boolean) =>
  ["BlockLiteralContent", "Comment"].includes(name) || (name === "QuotedLiteral" && !isJson);

const NAME = /^[\w-]*$/;
/** A plain value, such as `text/plain` or `7z`. */
const VALUE = /^[^\s"',{}[\]#]*$/;

/**
 * In a JSON file names and texts are written with quotes, and nothing else is. Where one is typed
 * already, the new ones take its place, and that of the one behind it.
 */
const inJson =
  (text: string, after = ""): Completion["apply"] =>
  (view, completion, from, to) => {
    const { state } = view;
    const written = /^(".*"|true|false|null|-?[\d.]+)$/.test(text) ? text : JSON.stringify(text);
    const isOpen = hasQuoteBefore(state, from);
    const rest = isOpen ? /^[^\s"',{}[\]#]*"?/.exec(state.sliceDoc(to, state.doc.lineAt(to).to))![0].length : 0;
    view.dispatch({
      ...insertCompletionText(state, written + after, isOpen ? from - 1 : from, to + rest),
      annotations: pickedCompletion.of(completion),
    });
  };
const hasQuoteBefore = (state: EditorState, place: number) => place > 0 && state.sliceDoc(place - 1, place) === '"';

const keyOption = ({ about, required }: Key): Partial<Completion> => ({
  boost: required ? 2 : 0,
  ...(required ? { detail: "required" } : {}),
  ...(about ? { info: about } : {}),
});

const valueOption =
  ({ param }: Key) =>
  ({ text, about, only_in_cof }: KeyValue_Serialize): Completion => ({
    label: text,
    type: "value",
    ...(param?.default === text ? { detail: "default" } : {}),
    ...(only_in_cof ? { detail: "only in cof" } : {}),
    ...(about ? { info: about } : {}),
  });

/** What one can write here: a key, one of its values, or the path of something in the state. */
export function completions(
  vocabulary: () => Vocabulary,
  inspection: () => Inspection | null,
  lastRun: () => LastRun | null = () => null,
  isJson = false,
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
    if (inText(syntaxTree(state).resolveInner(pos, -1).name, isJson)) return null;
    const around = aroundOf(state.doc, pos, vocabulary());
    if (!around) return null;
    const { keys, key, others, step, typed } = around;
    const from = typed.from + (isJson && state.sliceDoc(typed.from, pos).startsWith('"') ? 1 : 0);
    const written = state.sliceDoc(from, pos);
    if (typed.what === "value") {
      // The values of a list are for its items.
      if (!key || key.values.length === 0 || (key.list && keys !== null) || !VALUE.test(written)) return null;
      const values = key.values.map(valueOption(key));
      const options = isJson ? values.map((value) => ({ ...value, apply: inJson(value.label) })) : values;
      return { from, options, validFor: VALUE };
    }
    const known = keys === null ? undefined : vocabulary()[keys];
    if (!known || !NAME.test(written) || (!written && !context.explicit)) return null;
    const after = state.sliceDoc(pos, state.doc.lineAt(pos).to);
    const hasValue = /^[\w-]*"?\s*:/.test(after);
    const options = known
      .filter(({ name }) => !others.some(({ key }) => key === name))
      .map((key, place): Completion => ({
        label: key.name,
        type: "key",
        ...(hasValue ? {} : { apply: `${key.name}: ` }),
        ...(isJson ? { apply: inJson(key.name, hasValue ? "" : ": ") } : {}),
        ...(key.param ? paramOption(key.param, key, place, { others, step, known }) : keyOption(key)),
      }));
    return { from, options, validFor: NAME };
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
