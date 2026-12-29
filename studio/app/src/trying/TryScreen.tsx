import { createEffect, createMemo, createSignal, For, onSettled, Show } from "solid-js";
import type { EditorView } from "@codemirror/view";
import type { TryReply, TryView } from "../core/core";
import { questionIn } from "../drawing/words";
import { stayAtEnd } from "../flow/stay-at-end";
import { Pane } from "../frame/Pane";
import { Split } from "../frame/Split";
import { Button } from "../kit/button";
import { JsonTree } from "../kit/JsonTree";
import { Markdown } from "../kit/Markdown";
import { timeText } from "../runs/clock";
import { useStudio } from "../studio";
import { promptEditor, undoIn } from "./prompt-editor";
import { AS_IT_RAN, isTryGoing, withoutEnd } from "./trying";

/** One step of a run, and what came of it: as it ran, and in each try. */
export function TryScreen() {
  const { trying } = useStudio();
  onSettled(() => {
    trying.show(true);
    return () => trying.show(false);
  });
  return (
    <div class="try-screen">
      <div class="try-left">
        <Split
          id="try-left"
          orientation="vertical"
          parts={[
            { name: "Prompt", size: 42, min: "170px", content: () => <PromptPane /> },
            { name: "Input", size: 58, min: "110px", content: () => <InputPane /> },
          ]}
        />
      </div>
      <Columns />
    </div>
  );
}

const cards = () => document.querySelector<HTMLElement>(".try-card.on") ?? document.querySelector<HTMLElement>(".try-card");

function PromptPane() {
  const { trying } = useStudio();
  const step = () => trying.step()!;
  const about = () => `${step().names.at(-1)}${trying.isEdited() ? ", edited" : ""}`;
  return (
    <Pane title="Prompt" about={about()} active>
      <Show
        when={step().prompt}
        fallback={
          <p class="muted">
            {step().no_prompt ??
              `${step().names.at(-1)} is no prompt. A try runs it again as it is, with the input that it had in the run.`}
          </p>
        }
      >
        <PromptText />
      </Show>
    </Pane>
  );
}

function PromptText() {
  const studio = useStudio();
  const { trying } = studio;
  const [canUndo, setCanUndo] = createSignal(false);
  let place!: HTMLDivElement;
  let editor: EditorView | null = null;
  onSettled(() => {
    const { text, line } = trying.step()!.prompt!;
    const made = promptEditor(place, {
      text: trying.text(),
      asItRan: withoutEnd(text),
      first: line,
      onText: (now) => trying.setText(now),
      onUndo: setCanUndo,
      onLeave: () => cards()?.focus(),
    });
    editor = made;
    made.focus();
    return () => made.destroy();
  });
  return (
    <div class="try-prompt">
      <Show when={trying.step()!.prompt!.file}>{(file) => <p class="muted try-file">in {file()}</p>}</Show>
      <div ref={(element) => (place = element)} class="prompt-editor" />
      <div class="pane-actions">
        <Button class="btn btn-primary" data-press="off" disabled={!trying.isEdited()} onClick={() => trying.keep()}>
          Keep This Prompt
        </Button>
        <Button class="btn btn-outline" disabled={!canUndo()} onClick={() => editor && undoIn(editor)}>
          Undo
        </Button>
      </div>
    </div>
  );
}

/** What the step read, as it is in the run. */
function InputPane() {
  const { trying } = useStudio();
  const inputs = () => trying.step()!.inputs;
  const about = () => {
    const [first, ...others] = inputs();
    if (!first) return undefined;
    return `${others.length === 0 ? first.reference : `${inputs().length} values`}, from the run`;
  };
  return (
    <Pane title="Input" about={about()}>
      <div class="try-inputs" role="group" aria-label="What it read" tabindex="0">
        <For each={inputs()} fallback={<p class="muted">It reads nothing that the run wrote.</p>}>
          {({ reference, value, size }) => (
            <>
              <Show when={inputs().length > 1}>
                <h3 class="sub">
                  {reference} · {size}
                </h3>
              </Show>
              <Show when={value} fallback={<p class="muted">It had no value.</p>}>
                {(value) => <pre class="try-input">{value().text}</pre>}
              </Show>
            </>
          )}
        </For>
      </div>
    </Pane>
  );
}

function Columns() {
  const studio = useStudio();
  const { trying } = studio;
  let place!: HTMLDivElement;
  const move = (by: number) => {
    trying.chooseBeside(by);
    requestAnimationFrame(() => cards()?.focus());
  };
  // A new one is to the right of all others.
  createEffect(
    () => trying.chosen(),
    () => {
      requestAnimationFrame(() => cards()?.scrollIntoView({ block: "nearest", inline: "nearest" }));
    },
  );
  // What had the focus can go: a try that is closed, or the button that stopped it.
  createEffect(
    () => trying.tries().map(({ id, status }) => `${id} ${status}`),
    () => {
      requestAnimationFrame(() => {
        if (document.activeElement === document.body && !studio.isDialogOpen()) cards()?.focus();
      });
    },
  );
  return (
    <div
      ref={(element) => (place = element)}
      class="try-columns"
      role="group"
      aria-label="Replies, side by side"
      onKeyDown={(event) => {
        if (event.metaKey || event.ctrlKey || event.altKey || !place.contains(event.target as Node)) return;
        const by = { ArrowLeft: -1, ArrowRight: 1 }[event.key];
        if (by === undefined) return;
        event.preventDefault();
        move(by);
      }}
    >
      <Card id={AS_IT_RAN} title="As It Ran" came={trying.step()!.as_it_ran} />
      <For each={trying.tries()} keyed={({ id }) => id}>
        {(view) => <Card id={view().id} title={titleOf(view())} came={view().came} view={view()} />}
      </For>
    </div>
  );

  function titleOf({ prompt }: TryView) {
    const then = trying.step()!.prompt?.text ?? null;
    if (then === null) return "Tried Again";
    return prompt === null || prompt === then ? "The Same Prompt" : "Your Prompt";
  }
}

const DOING: Record<string, string> = { waits: "Waiting", thinking: "Thinking", writing: "Writing", deciding: "Deciding" };

function Card(props: { id: string; title: string; came: TryReply; view?: TryView | undefined }) {
  const studio = useStudio();
  const { trying } = studio;
  const isOn = () => trying.chosen() === props.id && props.view !== undefined;
  const goes = createMemo(() => props.view !== undefined && isTryGoing(props.view));
  const time = () => props.came.time ?? (goes() && props.view!.started ? timeText(trying.since(props.view!.started)) : "—");
  const by = () => props.came.line ?? [props.came.provider, props.came.model].filter(Boolean).join(" / ");
  const text = createMemo(() => props.came.reply?.text ?? "");
  const nothing = () => {
    const { view } = props;
    if (view && isTryGoing(view)) return `${DOING[view.doing ?? ""] ?? "Starting"} …`;
    return view?.status === "stopped" ? "Stopped before it wrote anything." : props.came.error ? "" : "Nothing came back.";
  };
  const question = () => props.came.question;
  return (
    <section
      class={["try-card", { on: isOn() }]}
      aria-label={[props.title, by()].filter(Boolean).join(", ")}
      aria-current={trying.chosen() === props.id ? "true" : undefined}
      tabindex="0"
      onFocusIn={() => trying.choose(props.id)}
      onPointerDown={() => trying.choose(props.id)}
    >
      <h3 class="try-title">
        {props.title}
        <Show when={props.view}>
          {(view) => (
            <Button
              class="try-close"
              data-press="off"
              aria-label="Close the try"
              title="Close the try (x)"
              onClick={() => trying.close(view().id)}
            >
              ×
            </Button>
          )}
        </Show>
      </h3>
      <p class="try-by" title={by()}>
        {by()}
      </p>
      <dl class="try-numbers">
        <div>
          <dd>{time()}</dd>
          <dt>time</dt>
        </div>
        <div>
          <dd>{props.came.tokens ?? "—"}</dd>
          <dt>tokens</dt>
        </div>
        <div>
          <dd>{props.came.cost ?? "—"}</dd>
          <dt>cost</dt>
        </div>
      </dl>
      <div class="try-reply" ref={stayAtEnd(() => (goes() && props.came.is_part ? text() : null))}>
        <Show when={props.came.error}>{(error) => <pre class="step-error">{error()}</pre>}</Show>
        <Show when={text()} fallback={<p class="muted">{nothing()}</p>}>
          <Show when={props.came.reply?.is_json && !props.came.is_part} fallback={<Markdown text={text()} isWriting={goes()} />}>
            <JsonTree text={text()} />
          </Show>
        </Show>
      </div>
      <div class="try-end">
        <Show when={question()}>
          {(question) => (
            <p class="try-question">
              <span class="try-sign">◆</span>
              <span class="try-asks" title={question().text ?? question().name}>
                {questionIn(question().text ?? "") ?? question().name}
              </span>
              <Show when={question().answer} fallback={<span class="muted">{goes() ? "not yet" : "not asked"}</span>}>
                {(answer) => (
                  <>
                    <b class="answer-pill">{answer()}</b>
                    <span class="muted">{question().leads}</span>
                  </>
                )}
              </Show>
            </p>
          )}
        </Show>
        <Show when={props.view} fallback={<span class="btn btn-outline try-kept">Kept in the Run</span>}>
          {(view) => (
            <Show
              when={goes()}
              fallback={
                <Show
                  when={view().status === "done"}
                  fallback={<span class="try-over">{view().status === "failed" ? "✗ Failed" : "Stopped"}</span>}
                >
                  <Button
                    class="btn"
                    data-press="off"
                    onClick={() => {
                      trying.choose(props.id);
                      void studio.goOnWithReply();
                    }}
                  >
                    Go On with This Reply <kbd>g</kbd>
                  </Button>
                </Show>
              }
            >
              <Button class="btn stop" data-press="off" onClick={() => trying.stop(view().id)}>
                ■ {view().status === "stopping" ? "End Now" : "Stop"}
              </Button>
            </Show>
          )}
        </Show>
      </div>
    </section>
  );
}
