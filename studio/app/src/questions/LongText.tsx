import { createMemo, createSignal, Show } from "solid-js";
import { Button } from "../kit/button";
import { Markdown } from "../kit/Markdown";
import { beginningOf, isPlain } from "./long-text";

/** What there is to read before one answers: the beginning of it, and all of it when somebody wants to. */
export function LongText(props: { text: string }) {
  const [isWhole, setWhole] = createSignal(false);
  const beginning = createMemo(() => beginningOf(props.text));
  const plain = createMemo(() => isPlain(props.text));
  const shown = () => (isWhole() ? props.text : beginning().text);
  return (
    <>
      <Show when={plain()} fallback={<Markdown text={shown()} />}>
        <pre class={["long-text", { whole: isWhole() }]} tabindex={isWhole() ? "0" : undefined}>
          {shown()}
        </pre>
      </Show>
      <Show when={beginning().said}>
        {(said) => (
          <p class="long-text-foot">
            <Show when={!isWhole()}>{said()} · </Show>
            <Button class="leads" aria-expanded={isWhole() ? "true" : "false"} onClick={() => setWhole((whole) => !whole)}>
              {isWhole() ? "Show Less" : "Show All"}
            </Button>
          </p>
        )}
      </Show>
    </>
  );
}
