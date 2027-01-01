import { createEffect, For, onSettled, Show, untrack } from "solid-js";
import { matchesKeys, showKeys } from "../commands/keys";
import { Pane } from "../frame/Pane";
import { Quoted, visible } from "../kit/quoted";
import { clockText } from "../runs/clock";
import { useStudio } from "../studio";
import { goneText, unsentText, type Answering } from "./answering";
import { FormButton } from "./FormButton";
import { FormView } from "./FormView";
import { waitText } from "./wait-text";

/** The question that a run asks, in place of the details of its step. */
export function QuestionPane(props: { id: string }) {
  const { answering } = useStudio();
  const opened = () => (answering.opened()?.id === props.id ? answering.opened() : null);
  const step = () => answering.questions().find(({ id }) => id === props.id)?.step ?? opened()?.line().step ?? "";
  return (
    <Pane title="Question" about={step().split(".").at(-1)} active={opened() !== null} aside={<Others id={props.id} />}>
      <Show
        when={opened()}
        keyed
        fallback={
          <Show when={answering.refused()}>
            {(refused) => (
              <>
                <p class="form-error" role="alert">
                  {visible(refused().words)}
                </p>
                <Forget id={props.id} />
              </>
            )}
          </Show>
        }
      >
        {(one) => <Opened one={one} />}
      </Show>
    </Pane>
  );
}

/** The way to be rid of a question whose run isn't there any more. */
function Forget(props: { id: string }) {
  const { answering } = useStudio();
  const line = () => answering.questions().find(({ id }) => id === props.id);
  return (
    <Show when={line()?.paused}>
      {(paused) => (
        <FormButton class="btn btn-ghost" onClick={() => answering.askToForget(paused().run_id, line()!.run_name)}>
          Forget This Run…
        </FormButton>
      )}
    </Show>
  );
}

/** `1 of 3 ‹ ›`: the questions that wait, the oldest first. */
function Others(props: { id: string }) {
  const studio = useStudio();
  const all = () => studio.answering.questions();
  const at = () => all().findIndex(({ id }) => id === props.id);
  const go = (by: number) => {
    const next = all()[(at() + by + all().length) % all().length];
    if (next) studio.goToQuestion(next.id);
  };
  return (
    <Show when={at() >= 0 && all().length > 1}>
      <span class="question-others">
        <span class="muted">
          {at() + 1} of {all().length}
        </span>
        <FormButton aria-label="The Question Before" onClick={() => go(-1)}>
          ‹
        </FormButton>
        <FormButton aria-label="The Next Question" onClick={() => go(1)}>
          ›
        </FormButton>
      </span>
    </Show>
  );
}

function Opened(props: { one: Answering }) {
  const studio = useStudio();
  const { answering, watching } = studio;
  const { one } = untrack(() => ({ ...props }));
  const { platform } = studio.info;
  let place!: HTMLDivElement;
  const enter = () => {
    // Where one was before, or else the field that comes first.
    const form = place.querySelector<HTMLElement>(".form")!;
    if (form.contains(document.activeElement)) return;
    const control =
      form.querySelector<HTMLElement>("[data-field] input:checked") ??
      form.querySelector<HTMLElement>("[data-field] :is(input, textarea, button)");
    (control ?? form).focus({ preventScroll: true });
  };
  let entered = untrack(answering.entered);
  onSettled(() => {
    if (studio.takesQuestion()) enter();
  });
  createEffect(answering.entered, (now) => {
    if (now !== entered) enter();
    entered = now;
  });
  const later = () => {
    answering.later();
    studio.leaveQuestion();
  };
  const isSending = () => one.sent() === "sending";
  return (
    <div class="question-box" ref={(element) => (place = element)}>
      <div class="question-scroll">
        <Show when={one.line().by_model}>
          <p class="question-by-model">
            ▲ A model wrote this question, in <Quoted text={one.line().document} />.
          </p>
        </Show>
        <FormView
          state={one.state}
          choosePath={(isFolder) => answering.choosePath(one.id, isFolder)}
          onAnswer={() => void answering.send()}
          onLater={later}
          isMod={(event) => matchesKeys(event, "mod+enter", platform)}
        />
      </div>
      <Show
        when={one.gone()}
        fallback={
          <footer class="question-foot">
            <Show when={one.line().paused}>
              <p>
                <b>It isn’t running:</b> your answer starts it again.
                <For each={one.line().paused!.begins_again}>
                  {(name) => <> {visible(name)} has changed since: it begins again, and asks its questions again.</>}
                </For>
              </p>
            </Show>
            <Countdown one={one} now={watching.clock()} />
            <Show when={one.sent() === "waits"}>
              <p role="status">Your answer is sent. The run hasn’t looked at it yet.</p>
            </Show>
            <Show when={one.sent() === "another"}>
              <p role="status">This answer isn’t sent: the run hasn’t looked at an earlier one yet.</p>
            </Show>
            <div class="question-buttons">
              <FormButton
                class="btn btn-primary"
                data-press="off"
                disabled={isSending()}
                aria-keyshortcuts={platform === "macos" ? "Meta+Enter" : "Control+Enter"}
                onClick={() => answering.send()}
              >
                {one.state.isLast() ? "Answer" : "Next"} <kbd aria-hidden="true">{showKeys("mod+enter", platform)}</kbd>
              </FormButton>
              <Show when={one.state.page() > 0}>
                <FormButton class="btn btn-outline" onClick={() => one.state.back()}>
                  Back
                </FormButton>
              </Show>
              <FormButton class="btn btn-outline" aria-keyshortcuts="Escape" onClick={later}>
                Later <kbd aria-hidden="true">esc</kbd>
              </FormButton>
              <Forget id={one.id} />
              <span class="muted question-asked">asked at {clockText(Date.parse(one.line().asked_at))}</span>
            </div>
          </footer>
        }
      >
        {(gone) => (
          <footer class="question-foot">
            <p role="alert">
              <b>{goneText(gone())}.</b> {unsentText(gone(), one.sent())} It stays here until you close it.
            </p>
            <div class="question-buttons">
              <FormButton class="btn btn-primary" onClick={() => answering.close(one.id)}>
                Close
              </FormButton>
            </div>
          </footer>
        )}
      </Show>
    </div>
  );
}

/** When the defaults count, or the step fails, if nobody answers. */
function Countdown(props: { one: Answering; now: number }) {
  const countdown = () => props.one.line().countdown;
  return (
    <Show when={countdown()}>
      {(countdown) => (
        <p class="question-countdown">
          <Show
            when={countdown().ends_at}
            fallback={
              <>
                <span class="muted">
                  The countdown stands {props.one.line().paused ? "until the run goes on" : "while you write"}:
                </span>{" "}
                {waitText(countdown().left * 1000)} <span class="muted">left</span>
              </>
            }
          >
            {(ends) => (
              <>
                <span class="muted">Without an answer {countdown().fails ? "this step fails" : "the defaults count"} in</span>{" "}
                {waitText(Date.parse(ends()) - props.now)}
              </>
            )}
          </Show>
        </p>
      )}
    </Show>
  );
}
