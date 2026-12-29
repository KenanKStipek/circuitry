import type { JSX } from "@solidjs/web";
import { createMemo, For, Show, untrack } from "solid-js";
import type { FieldDraft, FormField, FormOption } from "../core/core";
import { visible } from "../kit/quoted";
import { Switch } from "../kit/switch";
import { dayWords } from "./day-words";
import { FEW, writeOwn, type FormState } from "./form-state";
import { FormButton } from "./FormButton";
import { LongText } from "./LongText";
import { OptionList } from "./OptionList";
import { OrderedOptions } from "./OrderedOptions";

export type FieldProps = {
  state: FormState;
  /** The place of the field in the form. */
  at: number;
  /** Asks for a file or a folder. Without it, a path can only be typed. */
  choosePath?: ((folder: boolean) => Promise<string | null>) | undefined;
};

/** What a control needs to know of its field. */
export type Control = {
  /** Different on the whole page. */
  id: string;
  field: FormField;
  draft: () => FieldDraft;
  /** The ids of what describes the control. */
  about: () => string | undefined;
  isWrong: () => boolean;
};

let forms = 0;
/** A beginning for the ids of a form, for two of them can be on the page. */
export const newFormId = () => `form-${++forms}`;

/** `1 to 3`, `at least 2` */
export function limitsOf({ min, max }: FormField): string | null {
  if (min !== null && max !== null) return min === max ? `${min}` : `${min} to ${max}`;
  if (min !== null) return `at least ${min}`;
  return max === null ? null : `at most ${max}`;
}

const FORMATS: Record<string, { type: string; shape: string }> = {
  date: { type: "date", shape: "2026-12-30" },
  time: { type: "time", shape: "14:30" },
  "date-time": { type: "datetime-local", shape: "2026-12-30T14:30" },
};

/** One question of a form, with what belongs to its kind. */
export function Field(props: FieldProps & { form: string }) {
  const { state, at, form, choosePath } = untrack(() => ({ ...props }));
  const field = state.form.fields[at]!;
  const id = `${form}-${at}`;
  const draft = createMemo(() => state.draft()[at]!);
  const problem = createMemo(() => state.problem(at));
  const hint = [
    field.is_required ? null : "optional",
    field.kind === "list" && !field.options ? "one in each line" : null,
    limitsOf(field),
  ].filter(Boolean);
  const about = () => [hint.length > 0 && `${id}-hint`, problem() && `${id}-problem`].filter(Boolean).join(" ") || undefined;
  const control: Control = { id, field, draft, about, isWrong: () => problem() !== null };
  // Several controls have a group with a name, and one control has a label.
  const isGroup = field.options !== null || field.kind === "boolean";
  const words = () => (
    <>
      {visible(field.question)}
      <Show when={hint.length > 0}>
        <small id={`${id}-hint`}>{hint.join(", ")}</small>
      </Show>
    </>
  );
  const rest = () => (
    <Show when={problem()}>
      {(problem) => (
        <p id={`${id}-problem`} class="form-error">
          ✗ {visible(problem())}
        </p>
      )}
    </Show>
  );
  return (
    <Show
      when={isGroup}
      fallback={
        <div class="field" data-field={String(at)}>
          <label class="field-question" for={id}>
            {words()}
          </label>
          <Written {...control} state={state} at={at} choosePath={choosePath} />
          {rest()}
        </div>
      }
    >
      <fieldset
        class="field"
        data-field={String(at)}
        aria-describedby={about()}
        aria-invalid={control.isWrong() ? "true" : undefined}
      >
        <legend class="field-question is-choice">{words()}</legend>
        <Show when={field.options} fallback={<YesOrNo {...control} state={state} at={at} />}>
          {(options) => <Options {...control} options={options()} state={state} at={at} />}
        </Show>
        {rest()}
      </fieldset>
    </Show>
  );
}

function Written(props: Control & FieldProps) {
  const { state, at, id, field, choosePath } = untrack(() => ({ ...props }));
  const type = (event: { currentTarget: HTMLInputElement | HTMLTextAreaElement }) =>
    state.change(at, { text: event.currentTarget.value }, true);
  const lines = field.lines ?? (field.kind === "list" ? 3 : null);
  const isWhole = field.kind === "integer";
  const hasEnds = field.min !== null && field.max !== null && field.min < field.max;
  const isFolder = field.format === "folder";
  const format = FORMATS[field.format ?? ""];
  const kind = (): "lines" | "number" | "path" | "day" | "line" => {
    if (lines !== null) return "lines";
    if (field.kind === "integer" || field.kind === "number") return "number";
    if (field.format === "file" || isFolder) return "path";
    return format ? "day" : "line";
  };
  const ask = async () => {
    const path = await choosePath?.(isFolder);
    if (path) state.change(at, { text: path });
  };
  const input = (others: JSX.InputHTMLAttributes<HTMLInputElement> = {}) => (
    <input
      id={id}
      class="palette-input"
      type={format?.type ?? "text"}
      placeholder={format?.shape}
      autocomplete="off"
      value={props.draft().text}
      aria-describedby={props.about()}
      aria-invalid={props.isWrong() ? "true" : undefined}
      onInput={type}
      {...others}
    />
  );
  const contents = {
    line: () => input(),
    lines: () => (
      <textarea
        id={id}
        class="palette-input field-lines"
        rows={Math.min(lines ?? 1, 12)}
        spellcheck={field.kind === "list" ? "false" : "true"}
        value={props.draft().text}
        aria-describedby={props.about()}
        aria-invalid={props.isWrong() ? "true" : undefined}
        onInput={type}
      />
    ),
    number: () => (
      <span class="field-number">
        {input({ inputmode: isWhole ? "numeric" : "decimal" })}
        <Show when={hasEnds}>
          <input
            type="range"
            class="field-range"
            tabindex="0"
            aria-label={`${visible(field.question)}, by a slider`}
            min={field.min!}
            max={field.max!}
            step={isWhole ? 1 : stepBetween(field.min!, field.max!)}
            value={props.draft().text.trim() === "" ? field.min! : props.draft().text}
            aria-valuetext={props.draft().text.trim() || "nothing yet"}
            onInput={type}
          />
        </Show>
      </span>
    ),
    path: () => (
      <span class="field-path">
        {input({ spellcheck: "false" })}
        <Show when={choosePath}>
          <FormButton class="btn btn-outline" aria-label={isFolder ? "Choose a Folder…" : "Choose a File…"} onClick={ask}>
            Choose…
          </FormButton>
        </Show>
      </span>
    ),
    day: () => (
      <span class="field-day">
        {input()}
        {/* WebKit shows the time that it is now in an empty field, which looks like an answer. */}
        <span class="muted">{props.draft().text ? dayWords(props.draft().text, new Date()) : "nothing yet"}</span>
      </span>
    ),
  };
  return <>{contents[kind()]()}</>;
}

/** About a hundred steps from one end to the other, in tens, fives, twos or ones. */
export function stepBetween(min: number, max: number): number {
  const about = (max - min) / 100;
  const ten = 10 ** Math.floor(Math.log10(about) + 1e-9);
  const step = [1, 2, 5, 10].findLast((times) => times * ten <= about * (1 + 1e-9)) ?? 1;
  return Number((step * ten).toPrecision(1));
}

function YesOrNo(props: Control & FieldProps) {
  const { state, at, id } = untrack(() => ({ ...props }));
  const yes = () => props.draft().yes;
  // Nothing is chosen yet, which a switch couldn't show: it would say no.
  const isOpen = untrack(yes) === null;
  return (
    <Show
      when={isOpen}
      fallback={
        <label class="field-switch">
          <Switch class="toggle" checked={yes() === true} onCheckedChange={(yes) => state.change(at, { yes })} />
          {yes() ? "yes" : "no"}
        </label>
      }
    >
      <span class="field-short">
        <For each={[true, false]}>
          {(its) => (
            <Choice kind="radio" name={id} isChosen={yes() === its} onChange={() => state.change(at, { yes: its })}>
              {its ? "Yes" : "No"}
            </Choice>
          )}
        </For>
      </span>
    </Show>
  );
}

/** One of several, or a tick, as a card: the whole of it can be clicked. */
export function Choice(props: {
  kind: "radio" | "checkbox";
  name: string;
  isChosen: boolean;
  about?: string | null;
  onChange: () => void;
  children: JSX.Element;
}) {
  const aboutId = () => `${props.name}-about`;
  return (
    <label class="choice">
      <input
        type={props.kind}
        name={props.name}
        class="sr-only"
        // Said here, so that Tab goes there on macOS too.
        tabindex="0"
        checked={props.isChosen}
        aria-describedby={props.about ? aboutId() : undefined}
        onChange={() => props.onChange()}
      />
      <span class={["choice-mark", props.kind === "radio" ? "is-one" : "is-tick"]} aria-hidden="true" />
      <span class="choice-words">
        <span class="choice-label">{props.children}</span>
        <Show when={props.about}>{(about) => <span class="choice-about">{visible(about())}</span>}</Show>
      </span>
    </label>
  );
}

function Options(props: Control & FieldProps & { options: FormOption[] }) {
  const { state, at, id, field, options } = untrack(() => ({ ...props }));
  const isList = field.kind === "list";
  const isChosen = (place: number) => props.draft().chosen.includes(place);
  const isShort = options.every(({ label, description, preview }) => !description && !preview && label.length < 24);
  const chosen = createMemo(() => props.draft().chosen.filter((place) => place < options.length));
  /** What there is to see of what was chosen last. */
  const preview = createMemo(() => options[chosen().at(-1) ?? -1]?.preview ?? null);
  const isMany = options.length > FEW;
  return (
    <>
      <Show when={field.is_ordered}>
        <OrderedOptions {...props} isMany={isMany} />
      </Show>
      <Show when={isMany}>
        <OptionList
          id={id}
          options={options}
          chosen={chosen()}
          isList={isList}
          label={visible(field.question)}
          onChoose={(place) => state.choose(at, place)}
        />
      </Show>
      <Show when={!isMany && !field.is_ordered}>
        <div class={isShort && !field.takes_own ? "field-short" : "field-cards"}>
          <For each={options}>
            {({ label, description }, place) => (
              <Choice
                kind={isList ? "checkbox" : "radio"}
                name={isList ? `${id}-${place()}` : id}
                isChosen={isChosen(place())}
                about={description}
                onChange={() => state.choose(at, place())}
              >
                {visible(label)}
              </Choice>
            )}
          </For>
          <Show when={field.takes_own}>
            <OwnAnswers {...props} />
          </Show>
        </div>
      </Show>
      <Show when={(isMany || field.is_ordered) && field.takes_own}>
        <OwnAnswers {...props} />
      </Show>
      <Show when={!isList && !field.is_required && props.draft().chosen.length > 0}>
        <FormButton class="field-clear" onClick={() => state.change(at, { chosen: [] })}>
          Choose Nothing
        </FormButton>
      </Show>
      <Show when={preview()}>
        {(preview) => (
          <div class="field-preview">
            <LongText text={preview()} />
          </div>
        )}
      </Show>
    </>
  );
}

/** The answers of one's own, beside the options. In a list, there is always room for one more. */
function OwnAnswers(props: Control & FieldProps) {
  const isList = untrack(() => props.field.kind === "list");
  const places = createMemo(() => {
    const { own } = props.draft();
    const isFull = isList && own.every((text) => text.trim() !== "");
    return [...Array(isFull ? own.length + 1 : Math.max(own.length, 1)).keys()];
  });
  return <For each={places()}>{(nth) => <OwnAnswer {...props} nth={nth} />}</For>;
}

/** An answer of one's own: chosen by typing it. */
function OwnAnswer(props: Control & FieldProps & { nth: number }) {
  const { state, at, id, field, nth } = untrack(() => ({ ...props }));
  const isList = field.kind === "list";
  const place = field.options!.length + nth;
  let input!: HTMLInputElement;
  const own = () => props.draft().own[nth] ?? "";
  const isChosen = () => props.draft().chosen.includes(place);
  const write = (text: string, isTyped: boolean) => state.change(at, writeOwn(field, state.newest()[at]!, nth, text), isTyped);
  return (
    <div class="own-answer">
      <Choice
        kind={isList ? "checkbox" : "radio"}
        name={isList ? `${id}-own-${nth}` : id}
        isChosen={isChosen()}
        onChange={() => {
          if (isList && isChosen()) return state.choose(at, place);
          write(own(), false);
          input.focus();
        }}
      >
        Something Else
      </Choice>
      <input
        ref={(element) => (input = element)}
        class="palette-input"
        type="text"
        autocomplete="off"
        aria-label={`${visible(field.question)}, in your own words${nth > 0 ? `, ${nth + 1}` : ""}`}
        value={own()}
        onInput={(event) => write(event.currentTarget.value, true)}
      />
    </div>
  );
}
