import { yamlLanguage } from "@codemirror/lang-yaml";
import type { Text } from "@codemirror/state";

type SyntaxNode = ReturnType<typeof yamlLanguage.parser.parse>["topNode"];

export type Entry = { key: string; value: string };

/** A mapping that a place is in. */
export type Mapping = {
  /** The entry that the place is in. */
  own: Entry | null;
  others: Entry[];
  /** It is an item of a list, or, without an entry, perhaps a plain value there. */
  item: boolean;
};

export type YamlPlace = {
  /** From the outside to the inside. */
  mappings: Mapping[];
  /** What is written at the place, and where that begins. */
  typed: { what: "key" | "value"; from: number } | null;
};

const KEY = String.raw`[\w-]+|"[^"]*"|'[^']*'`;
const LINE = new RegExp(String.raw`^(${KEY})\s*:(?:\s+(.*))?$`);
const TYPED_KEY = /^\s*(?:- +)*([\w-]*)$/;
const TYPED_VALUE = new RegExp(String.raw`^\s*(?:- +)*(?:${KEY})\s*:\s+(\S*)$`);

/** A text without its quotes, or without the comment after it. */
function plain(written: string): string {
  const quoted = /^(["'])(.*?)\1/s.exec(written);
  return quoted ? quoted[2]! : written.replace(/(^|\s)#.*$/s, "").trim();
}

/** A line `  - key: value`: where its key begins, and what it is. */
type Line = { indent: number; item: boolean; entry: Entry | null; empty: boolean };

function lineOf(text: string): Line {
  const [, spaces = "", dashes = "", rest = ""] = /^(\s*)((?:- +|-$)*)(.*)$/.exec(text) ?? [];
  const [, key, value = ""] = LINE.exec(rest) ?? [];
  return {
    indent: spaces.length + dashes.length,
    item: dashes !== "",
    entry: key === undefined ? null : { key: plain(key), value: plain(value) },
    empty: rest === "" || rest.startsWith("#"),
  };
}

/**
 * Which mappings a place is in, and what they have. In lines below each other their indentation says
 * it, which also works in a text that is only half written. In braces the editor's own parser does.
 */
export function yamlPlace(text: Text, place: number): YamlPlace {
  const inner = inBraces(text, place);
  const line = text.lineAt(inner.from);
  const isInBraces = inner.mappings.length > 0;
  const outer = inLines(text, line.number, !isInBraces);
  if (isInBraces) return { mappings: [...outer, ...inner.mappings], typed: inner.typed };
  const before = line.text.slice(0, place - line.from);
  const value = TYPED_VALUE.exec(before);
  const written = (value ?? TYPED_KEY.exec(before))?.[1];
  return {
    mappings: outer,
    typed: written === undefined ? null : { what: value ? "value" : "key", from: place - written.length },
  };
}

/** The mappings around a line by their indentation. `isPlace`: the line itself is in one, too, when it has no key. */
function inLines(text: Text, number: number, isPlace: boolean): Mapping[] {
  const at = (number: number) => lineOf(text.line(number).text);

  /** The entries beside the line `number` at this indentation, in the same item. */
  const beside = (number: number, { indent, item }: Line): Pick<Mapping, "others" | "item"> => {
    const others: Entry[] = [];
    let isItem = item;
    for (let up = number - 1; !isItem && up >= 1; up--) {
      const line = at(up);
      if (line.empty && !line.item) continue;
      if (line.indent < indent) break;
      if (line.indent !== indent) continue;
      if (line.entry) others.push(line.entry);
      isItem = line.item;
    }
    for (let down = number + 1; down <= text.lines; down++) {
      const line = at(down);
      if (line.empty && !line.item) continue;
      if (line.indent < indent || (line.indent === indent && line.item)) break;
      if (line.indent === indent && line.entry) others.push(line.entry);
    }
    return { others, item: isItem };
  };

  const mappings: Mapping[] = [];
  const own = at(number);
  if (isPlace || own.entry) mappings.push({ own: own.entry, ...beside(number, own) });
  let { indent } = own;
  for (let up = number - 1; up >= 1 && indent > 0; up--) {
    const line = at(up);
    if (line.entry === null || line.indent >= indent) continue;
    indent = line.indent;
    mappings.unshift({ own: line.entry, ...beside(up, line) });
  }
  return mappings;
}

/** The mappings in braces around a place, and where the outermost braces or brackets begin. */
function inBraces(text: Text, place: number): YamlPlace & { from: number } {
  for (const number of linesAbove(text, place)) {
    if (!/[{[]/.test(text.line(number).text)) continue;
    const found = inBracesFrom(text, number, place);
    if (found) return found;
  }
  return { mappings: [], typed: null, from: place };
}

/** How deep a line is: what is in it is deeper. */
const depthOf = (text: string) => (lineOf(text).entry ? lineOf(text).indent : text.search(/\S|$/));

/** The line of a place and those that it is in, by their indentation, from the outside to the inside. */
function linesAbove(text: Text, place: number): number[] {
  const { number } = text.lineAt(place);
  const lines = [number];
  let depth = depthOf(text.line(number).text);
  for (let up = number - 1; up >= 1 && depth > 0; up--) {
    const above = text.line(up).text;
    if (lineOf(above).empty || depthOf(above) >= depth) continue;
    depth = depthOf(above);
    lines.unshift(up);
  }
  return lines;
}

/**
 * Reads only the lines that belong to the line `first`, with a word where one is about to be
 * written. In the tree of the whole text, braces that aren't closed yet have the rest of it in them.
 */
function inBracesFrom(text: Text, first: number, place: number): (YamlPlace & { from: number }) | null {
  const start = text.line(first).from;
  const depth = depthOf(text.line(first).text);
  let last = text.lineAt(place).number;
  for (; last < text.lines; last++) {
    const { text: next } = text.line(last + 1);
    if (next.trim() !== "" && depthOf(next) <= depth && !/^\s*[}\]]/.test(next)) break;
  }
  const before = text.sliceString(start, place);
  const word = /[\s{[,:]$/.test(before) ? "x" : "";
  const part = before + word + text.sliceString(place, text.line(last).to);
  const at = place - start;

  const found: YamlPlace & { from: number } = { mappings: [], typed: null, from: place };
  let isInnermost = true;
  for (let node: SyntaxNode | null = yamlLanguage.parser.parse(part).resolveInner(at, word ? 1 : -1); node; node = node.parent) {
    const [open, close] = [node.firstChild?.name, node.lastChild?.name];
    // A mapping that is an item of a list is there twice while it isn't closed, once without its brace.
    if (open !== "{" && open !== "[") continue;
    if (close === (open === "{" ? "}" : "]") && node.to <= at) continue;
    const { mapping, typed } = open === "{" ? inMapping(part, node, at) : inList(node, at);
    if (isInnermost) found.typed = { ...typed, from: start + typed.from };
    if (isInnermost || !mapping.item) found.mappings.unshift(mapping);
    found.from = start + node.from;
    isInnermost = false;
  }
  return isInnermost ? null : found;
}

type InBraces = { mapping: Mapping; typed: NonNullable<YamlPlace["typed"]> };

/** What is written here is a value of the list, or a mapping is about to begin. */
function inList(brackets: SyntaxNode, at: number): InBraces {
  const item = brackets.getChildren("Item").find(({ from, to }) => from <= at && at <= to);
  return { mapping: { own: null, others: [], item: true }, typed: { what: "key", from: item?.from ?? at } };
}

function inMapping(part: string, braces: SyntaxNode, at: number): InBraces {
  const entryOf = (pair: SyntaxNode): Entry[] => {
    const key = pair.getChild("Key");
    const colon = pair.getChild(":");
    const value = colon ? part.slice(colon.to, pair.to).trimStart() : "";
    return key ? [{ key: plain(part.slice(key.from, key.to)), value: plain(value) }] : [];
  };
  const pairs = braces.getChildren("Pair");
  const here = pairs.find(({ from, to }) => from <= at && at <= to);
  const others = pairs.filter((pair) => pair !== here).flatMap(entryOf);
  const colon = here?.getChild(":");
  if (!here || !colon || colon.to > at)
    return { mapping: { own: null, others, item: false }, typed: { what: "key", from: here?.from ?? at } };
  const spaces = /^\s*/.exec(part.slice(colon.to, at))![0].length;
  const own = entryOf(here)[0] ?? null;
  return { mapping: { own, others, item: false }, typed: { what: "value", from: colon.to + spaces } };
}
