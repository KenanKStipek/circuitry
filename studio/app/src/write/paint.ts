import { syntaxTree } from "@codemirror/language";
import { type Range } from "@codemirror/state";
import { Decoration, ViewPlugin, type DecorationSet, type EditorView, type ViewUpdate } from "@codemirror/view";

/** What a piece of text is. editor.css has the colors. */
export type Paint = "key" | "sign" | "comment" | "string" | "number" | "steer" | "template" | "name";
export type Painted = { from: number; to: number; paint: Paint };

/** The values of `type` and `mode` that decide what runs next. */
const STEERS = /^["']?(if|conditional|loop|reflector|model|cel|decision)["']?$/;
const TEMPLATE = /\{\{\{?[^{}]*\}?\}\}/g;
const CEL =
  /(?<string>"(?:[^"\\]|\\.)*"|'(?:[^'\\]|\\.)*')|(?<number>\b\d+(?:\.\d+)?\b)|(?<steer>\b(?:true|false|null|in)\b|[a-zA-Z_]\w*(?=\())|(?<sign>[&|!=<>?:+*/%-]+)/g;

export const templates = (text: string, start: number): Painted[] =>
  Array.from(text.matchAll(TEMPLATE), (match) => ({
    from: start + match.index,
    to: start + match.index + match[0].length,
    paint: "template",
  }));

/** The pieces of a CEL expression. Inside a quoted YAML value its quotes are no signs of CEL. */
function cel(text: string, start: number): Painted[] {
  const quoted = /^(["'])[\s\S]*\1$/.test(text) ? 1 : 0;
  return Array.from(text.slice(quoted, text.length - quoted).matchAll(CEL), (match) => {
    const [paint] = Object.entries(match.groups!).find(([, found]) => found !== undefined) as [Paint, string];
    const from = start + quoted + match.index;
    return { from, to: from + match[0].length, paint };
  });
}

type Tree = ReturnType<typeof syntaxTree>;

/** The pieces of a YAML text between two places, in order. */
export function paintYaml(
  tree: Tree,
  text: { sliceString(from: number, to: number): string },
  from: number,
  to: number,
): Painted[] {
  const painted: Painted[] = [];
  /** The key that the value under the cursor has. */
  const keyOf = (value: { node: { parent: Tree["topNode"] | null } }) => {
    let node = value.node.parent;
    while (node && node.name !== "Pair") node = node.name === "Item" ? null : node.parent;
    const key = node?.getChild("Key");
    return key ? text.sliceString(key.from, key.to) : "";
  };
  const value = (node: { from: number; to: number }, key: string, paint?: Paint) => {
    // Of a long text only what is seen.
    const [start, end] = [Math.max(node.from, from - 500), Math.min(node.to, to + 500)];
    const words = text.sliceString(start, end);
    if (key === "expr") painted.push({ from: start, to: end, paint: "name" }, ...cel(words, start));
    else if ((key === "type" || key === "mode") && STEERS.test(words)) painted.push({ from: start, to: end, paint: "steer" });
    else painted.push(...(paint ? [{ from: start, to: end, paint }] : []), ...templates(words, start));
  };
  tree.iterate({
    from,
    to,
    enter(node) {
      const add = (paint: Paint) => void painted.push({ from: node.from, to: node.to, paint });
      if (node.name === "Key") {
        add("key");
        return false;
      }
      if (node.name === "Comment") add("comment");
      else if (/^([[\]{},:?-]|Anchor|Alias|Tag|DirectiveEnd|BlockLiteralHeader)$/.test(node.name)) add("sign");
      else if (/^(Int|Float|Bool|Null)/.test(node.name)) add("number");
      else if (node.name === "Literal") {
        const words = text.sliceString(node.from, Math.min(node.to, node.from + 40));
        if (/^(-?\d+(\.\d+)?|true|false|null|~)$/.test(words)) add("number");
        else value(node, keyOf(node));
      } else if (node.name === "QuotedLiteral" || node.name === "BlockLiteralContent") value(node, keyOf(node), "string");
      return undefined;
    },
  });
  return painted.filter((piece) => piece.to > piece.from);
}

const marks = Object.fromEntries(
  (["key", "sign", "comment", "string", "number", "steer", "template", "name"] satisfies Paint[]).map((paint) => [
    paint,
    Decoration.mark({ class: `paint-${paint}` }),
  ]),
) as Record<Paint, Decoration>;

/** The colors of what is on screen: of a document, or only of the templates in a prompt file. */
export function painting(isYaml: boolean) {
  const paint = (view: EditorView): DecorationSet => {
    const pieces: Range<Decoration>[] = [];
    for (const { from, to } of view.visibleRanges) {
      const found = isYaml
        ? paintYaml(syntaxTree(view.state), view.state.doc, from, to)
        : templates(view.state.doc.sliceString(from, to), from);
      for (const piece of found) pieces.push(marks[piece.paint].range(piece.from, piece.to));
    }
    return Decoration.set(pieces, true);
  };
  return ViewPlugin.fromClass(
    class {
      decorations: DecorationSet;
      constructor(view: EditorView) {
        this.decorations = paint(view);
      }
      update(update: ViewUpdate) {
        const parsed = isYaml && syntaxTree(update.startState) !== syntaxTree(update.state);
        if (update.docChanged || update.viewportChanged || parsed) this.decorations = paint(update.view);
      }
    },
    { decorations: (plugin) => plugin.decorations },
  );
}
