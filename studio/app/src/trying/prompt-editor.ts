import { defaultKeymap, history, historyKeymap, isolateHistory, undo, undoDepth } from "@codemirror/commands";
import { Chunk } from "@codemirror/merge";
import { EditorState, RangeSet, StateField, Text, Transaction, type Extension, type Range } from "@codemirror/state";
import {
  Decoration,
  drawSelection,
  EditorView,
  GutterMarker,
  gutterLineClass,
  keymap,
  lineNumberMarkers,
  lineNumbers,
  lineNumberWidgetMarker,
  WidgetType,
  type DecorationSet,
} from "@codemirror/view";
import { nonce } from "../write/editor";
import { painting, templates } from "../write/paint";
import { changeBetween } from "../write/places";

/** A line of the prompt as it ran that isn't there any more. */
export type RemovedLine = { text: string; number: number; before: number };
/** What is different from the prompt as it ran, line by line: `added` are the numbers of the new lines, from 1 on. */
export function differenceOf(then: Text, now: Text): { removed: RemovedLine[]; added: number[] } {
  const removed: RemovedLine[] = [];
  const added: number[] = [];
  for (const { fromA, toA, fromB, toB } of Chunk.build(then, now)) {
    // A chunk ends after its last line's end, which isn't there at the end of the text.
    for (let at = fromA; at < toA && at <= then.length;) {
      const line = then.lineAt(at);
      removed.push({ text: line.text, number: line.number, before: Math.min(fromB, now.length) });
      at = line.to + 1;
    }
    for (let at = fromB; at < toB && at <= now.length;) {
      const line = now.lineAt(at);
      added.push(line.number);
      at = line.to + 1;
    }
  }
  return { removed, added };
}

class Removed extends WidgetType {
  constructor(
    readonly text: string,
    readonly number: number,
  ) {
    super();
  }
  override eq(other: Removed) {
    return other.text === this.text && other.number === this.number;
  }
  override toDOM() {
    const line = document.createElement("div");
    line.className = "prompt-removed";
    let at = 0;
    for (const { from, to } of templates(this.text, 0)) {
      const tag = document.createElement("span");
      tag.className = "paint-template";
      tag.textContent = this.text.slice(from, to);
      line.append(this.text.slice(at, from), tag);
      at = to;
    }
    line.append(this.text.slice(at) || "​");
    return line;
  }
}

class Numbered extends GutterMarker {
  constructor(
    readonly words: string,
    override elementClass: string,
  ) {
    super();
  }
  override eq(other: Numbered) {
    return other.words === this.words && other.elementClass === this.elementClass;
  }
  override toDOM() {
    return document.createTextNode(this.words);
  }
}

/** The line's color goes on under its number. */
class AddedLine extends GutterMarker {
  override elementClass = "prompt-added";
}
const addedNumber = new AddedLine();

type Difference = { decorations: DecorationSet; numbers: RangeSet<GutterMarker>; classes: RangeSet<GutterMarker> };
const addedLine = Decoration.line({ class: "prompt-added" });

function showDifference(then: Text, first: number): Extension {
  const read = ({ doc }: EditorState): Difference => {
    const { removed, added } = differenceOf(then, doc);
    const marks: Range<Decoration>[] = removed.map(({ text, number, before }) =>
      Decoration.widget({ widget: new Removed(text, number + first - 1), block: true, side: -1 }).range(before),
    );
    const lines = added.map((number) => doc.line(number).from);
    marks.push(...lines.map((from) => addedLine.range(from)));
    const numbers = added.map((number, at) => new Numbered(`+ ${number + first - 1}`, "").range(lines[at]!));
    return {
      decorations: Decoration.set(marks, true),
      numbers: RangeSet.of<GutterMarker>(numbers, true),
      classes: RangeSet.of<GutterMarker>(
        lines.map((from) => addedNumber.range(from)),
        true,
      ),
    };
  };
  const field = StateField.define<Difference>({
    create: read,
    update: (value, transaction) => (transaction.docChanged ? read(transaction.state) : value),
    provide: (field) => [
      EditorView.decorations.from(field, ({ decorations }) => decorations),
      lineNumberMarkers.from(field, ({ numbers }) => numbers),
      gutterLineClass.from(field, ({ classes }) => classes),
    ],
  });
  return [
    field,
    lineNumberWidgetMarker.of((_, widget) =>
      widget instanceof Removed ? new Numbered(`− ${widget.number}`, "prompt-removed-number") : null,
    ),
  ];
}

export type PromptParts = {
  text: string;
  /** The prompt as it ran, and the number of its first line in its file. */
  asItRan: string;
  first: number;
  onText: (text: string) => void;
  onUndo: (can: boolean) => void;
  /** Escape was pressed in it. */
  onLeave: () => void;
};

/** The editor of a prompt: what is different from the one that ran is shown in it, as in a patch. */
export function promptEditor(parent: HTMLElement, { text, asItRan, first, onText, onUndo, onLeave }: PromptParts): EditorView {
  const leave = () => {
    onLeave();
    return true;
  };
  const view = new EditorView({
    parent,
    state: EditorState.create({
      doc: asItRan,
      extensions: [
        EditorView.cspNonce.of(nonce()),
        EditorState.lineSeparator.of("\n"),
        EditorView.clipboardInputFilter.of((pasted) => pasted.replace(/\r\n?/g, "\n")),
        history(),
        drawSelection(),
        lineNumbers({ formatNumber: (number) => String(number + first - 1) }),
        EditorView.lineWrapping,
        EditorView.contentAttributes.of({ "aria-label": "The prompt", spellcheck: "true" }),
        painting(false),
        showDifference(Text.of(asItRan.split("\n")), first),
        // The screen has a command for this one.
        keymap.of([
          { key: "Escape", run: leave },
          ...defaultKeymap.filter(({ key }) => key !== "Mod-Enter" && key !== "Escape"),
          ...historyKeymap,
        ]),
        EditorView.updateListener.of(({ docChanged, state }) => {
          if (!docChanged) return;
          onText(state.doc.toString());
          onUndo(undoDepth(state) > 0);
        }),
      ],
    }),
  });
  // As a change of its own, so that the prompt as it ran is one step back also in a new editor.
  if (text !== asItRan)
    view.dispatch({
      changes: changeBetween(asItRan, text),
      annotations: [Transaction.addToHistory.of(true), isolateHistory.of("full")],
    });
  return view;
}

export const undoIn = (view: EditorView) => undo(view);
