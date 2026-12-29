import { createMemo, For, Show } from "solid-js";
import { Pane } from "../frame/Pane";
import { Button } from "../kit/button";
import { quoted } from "../flow/decision-words";
import { useStudio } from "../studio";
import { lastOf } from "./last-run";
import { allSteps, nameOf, readersOf, readsOf } from "./steps";

/** What the selected step reads, who reads it, and what it did in the latest run. */
export function StepPane() {
  const studio = useStudio();
  const { writing, watching } = studio;
  const step = createMemo(() => {
    const id = writing.selected();
    return allSteps(writing.inspection()?.outline.steps ?? []).find(({ step }) => step.document_path === id)?.step;
  });
  const reads = createMemo(() => readsOf(step()));
  const readers = createMemo(() => {
    const outline = writing.inspection()?.outline;
    const here = step();
    return outline && here ? readersOf(outline, here.document_path) : [];
  });
  const last = createMemo(() => step() && lastOf(watching.lastRun(), step()!));
  const runWords = () => (watching.lastRun()?.is_going ? "This run" : "Last run");
  return (
    <Pane title="Step" about={step() && nameOf(step()!)}>
      <Show when={step()} fallback={<p class="muted">Select a step in the text, the outline or the drawing.</p>}>
        <div class="step-columns">
          <section aria-label="Reads">
            <h3 class="sub">Reads</h3>
            <For each={reads()} fallback={<p class="muted">Nothing.</p>}>
              {(read) => (
                <Show when={read.step} fallback={<code class="read">{read.path}</code>}>
                  {(id) => (
                    <Button class="read leads" title="Go to the step that writes it" onClick={() => writing.select(id())}>
                      {read.path}
                    </Button>
                  )}
                </Show>
              )}
            </For>
          </section>
          <section aria-label="Read by">
            <h3 class="sub">Read by</h3>
            <For each={readers()} fallback={<p class="muted">No other step.</p>}>
              {({ id, words }) => (
                <Show when={id} fallback={<span class="reader">{words}</span>}>
                  <Button class="reader leads" onClick={() => writing.select(id)}>
                    {words}
                  </Button>
                </Show>
              )}
            </For>
          </section>
          <Show when={last()?.lines.length}>
            <section aria-label={runWords()}>
              <h3 class="sub">{runWords()}</h3>
              <For each={last()!.lines}>{(line) => <span class="reader">{line}</span>}</For>
              <Show when={last()!.value}>
                {(value) => (
                  <span class="reader muted" title={value()}>
                    {quoted(value())}
                  </span>
                )}
              </Show>
            </section>
          </Show>
        </div>
        <Show when={studio.stepHere()}>
          <div class="pane-actions">
            <Button class="btn" onClick={() => studio.tryStep()}>
              Try This Step <kbd>r</kbd>
            </Button>
          </div>
        </Show>
      </Show>
    </Pane>
  );
}
