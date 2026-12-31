import { createEffect, createMemo, For, onSettled, Show, untrack } from "solid-js";
import { visible } from "../kit/quoted";
import { Field, newFormId } from "./Fields";
import { answerText, FEW, type FormState } from "./form-state";
import { FormButton } from "./FormButton";
import { LongText } from "./LongText";

export type FormViewProps = {
  state: FormState;
  choosePath?: ((folder: boolean) => Promise<string | null>) | undefined;
  /** `mod+enter` in the form. */
  onAnswer?: () => void;
  /** Escape in the form. */
  onLater?: () => void;
  isMod: (event: KeyboardEvent) => boolean;
};

/** Whether a key that is pressed there writes something. */
const isWriting = (target: Element) =>
  target.matches("textarea, input:not([type=radio], [type=checkbox], [type=range])") || (target as HTMLElement).isContentEditable;

/** A form, made from its data alone: what there is to read, the fields, page by page, and a last look at the answers. */
export function FormView(props: FormViewProps) {
  const { state } = untrack(() => ({ ...props }));
  const { form, pages } = state;
  const id = newFormId();
  let place!: HTMLDivElement;
  const isReview = () => pages.length > 1 && state.page() === pages.length;
  const fields = createMemo(() => (pages[state.page()]?.fields ?? []).filter((field) => state.isAsked(field)), {
    equals: (one, other) => one.join() === other.join(),
  });
  const isAskedOn = (page: number) => pages[page]!.fields.some((field) => state.isAsked(field));
  // The title of a form with one question is that question, and it isn't said twice.
  const hasTitle = form.title !== form.fields[0]?.question;

  createEffect(state.toField, (to) => {
    if (!to) return;
    const within = to.field === null ? null : place.querySelector(`[data-field="${to.field}"]`);
    // Of several, the one that is chosen has the focus.
    const control =
      within?.querySelector<HTMLElement>("input:checked") ?? within?.querySelector<HTMLElement>("input, textarea, button");
    (control ?? place).focus({ preventScroll: true });
    within?.scrollIntoView({ block: "nearest" });
  });

  /** `1` to `9` choose, in the field that has the focus or in the first one with options. `0` chooses nothing. */
  const chooseBy = (key: string, target: Element): boolean => {
    const at = Number(target.closest("[data-field]")?.getAttribute("data-field") ?? -1);
    const canChoose = (field: number) => (form.fields[field]?.options?.length ?? Infinity) <= FEW + 1;
    const field = canChoose(at) ? at : fields().find(canChoose);
    const option = Number(key) - 1;
    if (field === undefined || !form.fields[field]!.options![option]) return false;
    state.choose(field, option);
    return true;
  };
  onSettled(() => {
    // On its own element: the page's own keys are heard after these.
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.defaultPrevented) return;
      const target = event.target as Element;
      if (event.key === "Enter" && props.isMod(event) && !event.shiftKey) props.onAnswer?.();
      else if (event.metaKey || event.ctrlKey || event.altKey) return;
      else if (event.key === "Escape") props.onLater?.();
      else if (!/^[0-9]$/.test(event.key) || isWriting(target)) return;
      // At an option a number that it doesn't have leads nowhere: elsewhere these are the keys of the screens.
      else if (!chooseBy(event.key, target) && !target.matches("input")) return;
      event.preventDefault();
    };
    // Somebody who goes on to another field is done with this one.
    const onFocusOut = (event: FocusEvent) => {
      const field = (event.target as Element).closest("[data-field]");
      const next = event.relatedTarget as Node | null;
      if (field && next && place.contains(next) && !field.contains(next)) state.touch(Number(field.getAttribute("data-field")));
    };
    place.addEventListener("keydown", onKeyDown);
    place.addEventListener("focusout", onFocusOut);
  });

  return (
    <div class="form" ref={(element) => (place = element)} tabindex="-1" role="group" aria-label={visible(form.title)}>
      <Show when={hasTitle}>
        <p class="form-title">{visible(form.title)}</p>
      </Show>
      <Show when={form.details}>
        {(details) => (
          <div class="form-details">
            <LongText text={details()} />
          </div>
        )}
      </Show>
      <Show when={pages.length > 1}>
        <nav class="form-pages" aria-label="Pages">
          <For each={pages}>
            {({ name }, at) => (
              <Show when={isAskedOn(at())}>
                <PageButton state={state} at={at()} name={visible(name) || "First"} />
              </Show>
            )}
          </For>
          <PageButton state={state} at={pages.length} name="Your Answers" />
        </nav>
      </Show>
      <For each={fields()}>{(at) => <Field form={id} state={state} at={at} choosePath={props.choosePath} />}</For>
      <Show when={isReview()}>
        <Review state={state} />
      </Show>
      <Show when={state.problemOfAll()}>{(problem) => <p class="form-error">✗ {visible(problem())}</p>}</Show>
    </div>
  );
}

function PageButton(props: { state: FormState; at: number; name: string }) {
  const isHere = () => props.state.page() === props.at;
  return (
    <FormButton class="form-page" aria-current={isHere() ? "step" : undefined} onClick={() => props.state.showPage(props.at)}>
      {props.name}
    </FormButton>
  );
}

/** Every answer in a line, before they are sent. */
function Review(props: { state: FormState }) {
  const { state } = untrack(() => ({ ...props }));
  const asked = () => state.form.fields.map((_, at) => at).filter((at) => state.isAsked(at));
  const problem = (at: number) => state.looked().problems.find(({ field }) => field === at)?.message;
  return (
    <dl class="form-review">
      <For each={asked()}>
        {(at) => {
          const field = state.form.fields[at]!;
          const answer = () => answerText(field, state.draft()[at]!);
          return (
            <div>
              <dt>{visible(field.question)}</dt>
              <dd>
                <Show when={!problem(at)} fallback={<span class="is-failed">✗ {visible(problem(at)!)}</span>}>
                  <Show when={answer()} fallback={<span class="muted">nothing</span>}>
                    {(answer) => <span class="form-answer">{answer()}</span>}
                  </Show>
                </Show>
              </dd>
            </div>
          );
        }}
      </For>
    </dl>
  );
}
