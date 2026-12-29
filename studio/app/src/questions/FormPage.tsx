import { createSignal, Show } from "solid-js";
import { matchesKeys } from "../commands/keys";
import type { FieldDraft } from "../core/core";
import { bigForm, lookLikeTheCore, recordedForms } from "../core/stand-in-questions";
import { Pane } from "../frame/Pane";
import { useStudio } from "../studio";
import { createFormState } from "./form-state";
import { FormButton } from "./FormButton";
import { FormView } from "./FormView";

/** A form for `pnpm dev` and the browser tests: `?form=every_kind`, any of the recorded ones, or `?form=big`. */
export async function formPage(address: URLSearchParams) {
  const name = address.get("form");
  const form = name === "big" ? bigForm(100, 1000) : (await recordedForms()).find((form) => form.name === name);
  if (!form) throw new Error(`There is no recorded form ${name}`);
  return function FormPage() {
    const studio = useStudio();
    const [sent, setSent] = createSignal<FieldDraft[] | null>(null);
    const write = async (draft: FieldDraft[]) => lookLikeTheCore(form, draft);
    const state = createFormState({ ...form, write, failed: (error) => console.error(error) });
    const choosePath = (isFolder: boolean) => Promise.resolve(isFolder ? "notes" : "notes/plan.md");
    const answer = () => void state.next().then((isRight) => isRight && setSent(state.newest()));
    return (
      <div class="form-page-only">
        <Pane title="Question" about={form.name} active>
          <div class="question-box">
            <div class="question-scroll">
              <FormView
                state={state}
                choosePath={choosePath}
                onAnswer={answer}
                isMod={(event) => matchesKeys(event, "mod+enter", studio.info.platform)}
              />
            </div>
            <footer class="question-foot">
              <Show when={sent()}>{(sent) => <output class="form-sent">{JSON.stringify(sent())}</output>}</Show>
              <FormButton class="btn btn-primary" onClick={answer}>
                {state.isLast() ? "Answer" : "Next"}
              </FormButton>
            </footer>
          </div>
        </Pane>
      </div>
    );
  };
}
