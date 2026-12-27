import { yamlLanguage } from "@codemirror/lang-yaml";
import { createMemo, For } from "solid-js";
import { paintYaml, type Paint } from "./paint";

/** A YAML text in the editor's colors, only to be read. */
export function YamlText(props: { text: string }) {
  const pieces = createMemo(() => piecesOf(props.text));
  return (
    <pre class="yaml-text">
      <code>
        <For each={pieces()}>{({ text, paint }) => (paint ? <span class={`paint-${paint}`}>{text}</span> : text)}</For>
      </code>
    </pre>
  );
}

/** The text cut where its color changes. Of two colors for the same place the later one counts, as in the editor. */
export function piecesOf(text: string): { text: string; paint: Paint | null }[] {
  const sliceString = (from: number, to: number) => text.slice(from, to);
  const painted = paintYaml(yamlLanguage.parser.parse(text), { sliceString }, 0, text.length);
  const paints: (Paint | null)[] = Array.from({ length: text.length }, () => null);
  for (const { from, to, paint } of painted) paints.fill(paint, from, to);
  const pieces: { text: string; paint: Paint | null }[] = [];
  for (let from = 0, at = 1; at <= text.length; at++) {
    if (at < text.length && paints[at] === paints[from]) continue;
    pieces.push({ text: text.slice(from, at), paint: paints[from]! });
    from = at;
  }
  return pieces;
}
