import { createSignal } from "solid-js";
import type { Core, FieldDraft, FormPreview } from "../core/core";
import { createAsking } from "../runs/asking";
import { createFormState, type FormState } from "./form-state";

/** The step that somebody writes, in the text as it is now. */
export type Written = { path: string; text: string; step: string };

export type Previewed = {
  step: string;
  /** `null` if there is too much wrong with the form to show it. */
  state: FormState | null;
  /** What is wrong with the form: `fields.what.options: is empty`. */
  problems: string[];
  /** Some of it is only known when the step runs. */
  isOpen: boolean;
};

/** What has to be the same for a draft to fit another form. */
const shapeOf = ({ form }: FormPreview) =>
  JSON.stringify(form?.fields.map(({ name, kind, options }) => [name, kind, options?.map(({ label }) => label)]));

/** The form of the step that is written, to be tried. Nothing of it is sent or kept. */
export function createPreviewing({ core, failed }: { core: Core; failed: (error: unknown) => void }) {
  let written: Written | null = null;
  let before: FormPreview | null = null;
  let state: FormState | null = null;
  let keeps = false;
  const [shown, setShown] = createSignal<Previewed | null>(null);

  const ask = ({ path, text, step }: Written, draft: FieldDraft[] | null) => core.previewForm(path, text, step, draft);
  /** The form, with what somebody has tried in it as long as it fits. */
  const stateOf = async (now: FormPreview, of: Written): Promise<FormState | null> => {
    const isAsBefore = before !== null && JSON.stringify([now.form, now.draft]) === JSON.stringify([before.form, before.draft]);
    if (isAsBefore) return state;
    const tried = state?.isWritten() && before && shapeOf(now) === shapeOf(before) ? state.newest() : null;
    const { form, draft, looked } = (tried && (await ask(of, tried))) || now;
    if (!form) return null;
    let last = looked;
    const write = async (draft: FieldDraft[]) => (last = (written && (await ask(written, draft))?.looked) || last);
    const next = createFormState({ form, draft, looked, write, failed });
    if (tried) next.change(0, {});
    return next;
  };
  const looks = createAsking(
    async (of: Written) => {
      const now = await ask(of, null);
      return now && { now, next: await stateOf(now, of) };
    },
    (found, { step }) => {
      if (!found) {
        if (!keeps) clear();
        return;
      }
      const { now, next } = found;
      if (state !== next) state?.stop();
      before = now;
      state = next;
      setShown({ step, state, problems: now.problems, isOpen: now.is_open });
    },
    failed,
  );
  const clear = () => {
    state?.stop();
    before = null;
    state = null;
    setShown(null);
  };

  return {
    /** The form of the step that was looked at last, or `null` if it asks nothing. */
    shown,
    /** With `isAsk` a text that can't be read for a moment leaves the form as it is. */
    look(of: Written | null, isAsk = false) {
      if (of === null || of.step !== written?.step || of.path !== written.path) clear();
      written = of;
      keeps = isAsk;
      if (of === null) return looks.drop();
      looks.want(of);
    },
  };
}
