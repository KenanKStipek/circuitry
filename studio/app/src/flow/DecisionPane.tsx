import { createEffect, createMemo, createSignal, For, Show } from "solid-js";
import { wholeQuestion } from "../drawing/words";
import { Pane } from "../frame/Pane";
import { Button } from "../kit/button";
import { askingTime, type Answer } from "../runs/on-document";
import { useStudio } from "../studio";
import { nameOf } from "../write/steps";
import { ifItHadSaid, onTheRecord, quoted, whatElse } from "./decision-words";
import type { About } from "./places";

/** A question that decided what ran: what was asked, what it read and answered each time, and what else could have been. */
export function DecisionPane(props: { about: Extract<About, { kind: "decision" }> }) {
  const studio = useStudio();
  const { watching } = studio;
  const step = () => props.about.step;
  const decision = () => props.about.decision;
  const times = createMemo(() => decision()?.times ?? []);
  const field = () => step().condition?.field ?? "";
  const isModel = () => step().condition?.mode !== "cel";
  /** Which answer is looked at. The last one, until another is chosen. */
  const [chosen, setChosen] = createSignal<number | null>(null);
  createEffect(
    () => decision()?.id,
    () => void setChosen(null),
  );
  const at = () => Math.min(chosen() ?? Infinity, times().length - 1);
  const record = createMemo(() => {
    const its = decision();
    const detail = watching.detail();
    return its && detail?.row.id === its.row ? onTheRecord(its, detail.record) : [];
  });
  const go = (id: string) => {
    const row = watching.run()?.steps.find((row) => row.id === id);
    if (row?.step) watching.select(row.step, id);
  };
  const isLoop = () => field() === "while";
  const when = ({ pass }: Answer) => pass ?? (isLoop() ? "before pass 1" : null);

  return (
    <Pane title="Decision" about={`${nameOf(step())} › ${field()}`}>
      <div class="decision-pane">
        <h3 class="sub">{isLoop() ? "Asked each time" : "Asked"}</h3>
        <pre class="whole">{step().condition?.text?.text.trim() ?? wholeQuestion(step().condition)}</pre>
        <h3 class="sub">{isModel() ? "What it read, and what it said" : "What it read, and what it was"}</h3>
        <Show when={times().length > 0} fallback={<p class="muted">It hasn’t been asked yet.</p>}>
          <ol class="answers">
            <For each={times()} keyed={false}>
              {(time, index) => (
                <li class={["answer-row", { chosen: at() === index }]}>
                  <Button class="answer-line" aria-pressed={at() === index ? "true" : "false"} onClick={() => setChosen(index)}>
                    <span class="muted">{when(time())}</span>
                    <span class="faint">{askingTime(watching.run()!, decision()!.row, time())}</span>
                    <span class="grow" />
                    <Show when={time().probability}>{(probability) => <span class="faint">{probability()}</span>}</Show>
                    <span class="answer-pill">{time().answer}</span>
                    <span class="muted">{time().followed}</span>
                  </Button>
                  <For each={time().read}>
                    {({ reference, row, short }) => (
                      <Show
                        when={row}
                        fallback={
                          <p class="answer-read" title={reference}>
                            “{quoted(short)}”
                          </p>
                        }
                      >
                        {(row) => (
                          <Button
                            class="answer-read leads"
                            title={`${reference}: go to the step that wrote it`}
                            onClick={() => go(row())}
                          >
                            “{quoted(short)}”
                          </Button>
                        )}
                      </Show>
                    )}
                  </For>
                </li>
              )}
            </For>
          </ol>
          <h3 class="sub">{ifItHadSaid(times()[at()]!, decision()!)}</h3>
          <p class="answer-else">{whatElse(decision()!, times()[at()]!, step())}</p>
        </Show>
        <Show when={record().length > 0}>
          <h3 class="sub">On the record</h3>
          <dl class="on-record">
            <For each={record()}>
              {({ path, value }) => (
                <div>
                  <dt>{path}</dt> <dd>{value}</dd>
                </div>
              )}
            </For>
          </dl>
        </Show>
      </div>
      <Show when={watching.document()?.file}>
        <div class="pane-actions">
          <Button class="btn btn-outline" onClick={() => studio.showInText(step().document_path)}>
            Show in Text
          </Button>
        </div>
      </Show>
    </Pane>
  );
}
