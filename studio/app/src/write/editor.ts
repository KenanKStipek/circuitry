import { acceptCompletion, autocompletion, closeBrackets, closeBracketsKeymap, completionKeymap } from "@codemirror/autocomplete";
import { defaultKeymap, history, historyKeymap, indentLess, indentMore } from "@codemirror/commands";
import { yaml } from "@codemirror/lang-yaml";
import {
  bracketMatching,
  codeFolding,
  foldGutter,
  foldKeymap,
  foldService,
  indentService,
  indentUnit,
  syntaxTree,
  type LanguageSupport,
} from "@codemirror/language";
import { highlightSelectionMatches, search, searchKeymap } from "@codemirror/search";
import { EditorState, type Extension } from "@codemirror/state";
import { drawSelection, EditorView, keymap, lineNumbers, type KeyBinding } from "@codemirror/view";
import type { FileKind, Inspection, LastRun, Vocabulary } from "../core/core";
import type { StepId } from "../drawing/overlay";
import { completions } from "./completion";
import { foundField, foundIn, foundInText } from "./found";
import { painting } from "./paint";

export type EditorParts = {
  vocabulary: () => Vocabulary;
  inspection: () => Inspection | null;
  lastRun: () => LastRun | null;
  /** The person wants to see a step that the text names. */
  onGoTo: (id: StepId) => void;
};

/** A step can be folded to its first line, which then says its name. */
const foldSteps = [
  foldService.of((state, lineStart, lineEnd) => {
    const step = foundIn(state).steps.find(({ from }) => from >= lineStart && from <= lineEnd);
    return step && step.to > lineEnd ? { from: lineEnd, to: step.to } : null;
  }),
  codeFolding({
    preparePlaceholder: (state, range) => /^\s*name:\s*(\S.*)$/m.exec(state.sliceDoc(range.from, range.to))?.[1] ?? "",
    placeholderDOM(_view, onClick, name: string) {
      const button = document.createElement("button");
      button.type = "button";
      button.className = "folded-step";
      button.textContent = name ? `${name} …` : "…";
      button.setAttribute("aria-label", name ? `Unfold ${name}` : "Unfold");
      button.addEventListener("click", onClick);
      return button;
    },
  }),
  foldGutter({
    markerDOM(open) {
      const mark = document.createElement("span");
      mark.className = open ? "fold-mark" : "fold-mark folded";
      mark.textContent = open ? "▾" : "▸";
      mark.title = open ? "Fold" : "Unfold";
      return mark;
    },
    // What can be folded changes when the core has read the text.
    foldingChanged: (update) => update.startState.field(foundField).steps !== update.state.field(foundField).steps,
  }),
];

/** The step whose result is read at a place. */
export const readAt = (state: EditorState, place: number): StepId | undefined =>
  foundIn(state).reads.find(({ from, to }) => from <= place && place <= to)?.step;

const goToReads = (onGoTo: (id: StepId) => void) =>
  EditorView.domEventHandlers({
    mousedown(event, view) {
      if (!(event.metaKey || event.ctrlKey) || event.button !== 0) return false;
      const place = view.posAtCoords({ x: event.clientX, y: event.clientY });
      const step = place === null ? undefined : readAt(view.state, place);
      if (step === undefined) return false;
      event.preventDefault();
      onGoTo(step);
      return true;
    },
  });

/** What belongs to a key without a value yet is written on the next line, further in. */
const indentAfterKey = indentService.of(({ state, unit }, place) => {
  const line = state.doc.lineAt(place);
  const before = line.text.slice(0, place - line.from).replace(/\s#.*$/, "");
  const colon = syntaxTree(state).resolveInner(line.from + before.trimEnd().length, -1);
  const pair = colon.name === ":" && colon.from >= line.from ? colon.parent : null;
  // In braces, the editor's own rule counts.
  return pair?.name === "Pair" && pair.parent?.name === "BlockMapping" ? pair.from - line.from + unit : undefined;
});

// The screen's commands have these keys (commands.ts), or have no use for them.
const NOT_HERE = ["Mod-Enter", "Mod-f", "Mod-d", "Mod-Alt-g", "F3"];
const isHere = ({ key }: KeyBinding) => !NOT_HERE.includes(key ?? "");
export const nonce = () => document.querySelector<HTMLMetaElement>('meta[property="csp-nonce"]')?.nonce ?? "";
let language: LanguageSupport | undefined;

function common(): Extension {
  return [
    EditorView.cspNonce.of(nonce()),
    // A lone carriage return in a file stays what it is; one that is pasted comes from Windows.
    EditorState.lineSeparator.of("\n"),
    EditorView.clipboardInputFilter.of((text) => text.replace(/\r\n?/g, "\n")),
    history(),
    drawSelection(),
    lineNumbers(),
    indentUnit.of("  "),
    EditorState.tabSize.of(2),
    search({ top: true }),
    highlightSelectionMatches(),
    keymap.of([
      // First, for Enter and Tab take a completion when there are some.
      ...completionKeymap,
      { key: "Tab", run: acceptCompletion },
      ...closeBracketsKeymap,
      ...defaultKeymap.filter(isHere),
      ...searchKeymap.filter(isHere),
      ...historyKeymap,
      ...foldKeymap,
      { key: "Tab", run: indentMore, shift: indentLess },
    ]),
  ];
}

/** Of no file. The first editor on the page brings the styles, so it needs the nonce already. */
export const noFile = (): EditorState => EditorState.create({ extensions: EditorView.cspNonce.of(nonce()) });

/** The editor of a file: of a document with all that is known of it, of any other text only its templates. */
export function editorFor(path: string, kind: FileKind, text: string, parts: EditorParts): EditorState {
  const isYaml = /\.(ya?ml|json)$/i.test(path);
  language ??= yaml();
  const extensions = [
    common(),
    EditorView.contentAttributes.of({ "aria-label": path, spellcheck: kind === "prompt" ? "true" : "false" }),
    painting(isYaml),
    isYaml ? [language, indentAfterKey, bracketMatching(), closeBrackets()] : EditorView.lineWrapping,
    kind === "document"
      ? [
          foundInText,
          foldSteps,
          goToReads(parts.onGoTo),
          autocompletion({
            override: [completions(parts.vocabulary, parts.inspection, parts.lastRun, /\.json$/i.test(path))],
            icons: false,
            // Between the name and what is beside it, or a screen reader reads them as one word.
            addToOptions: [{ render: () => document.createTextNode(" "), position: 60 }],
            defaultKeymap: false,
          }),
        ]
      : [],
  ];
  return EditorState.create({ doc: text, extensions });
}
