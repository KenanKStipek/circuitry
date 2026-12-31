import { Show } from "solid-js";
import type { BeforeRun, RunView } from "../core/core";
import { Button } from "../kit/button";
import { inOneLine, Quoted } from "../kit/quoted";
import { useStudio } from "../studio";

/** Before a run: the document has an error, and where. Whoever wants to can run it all the same. */
export function ErrorInDocument(props: { document: string; before: BeforeRun }) {
  const studio = useStudio();
  return (
    <Show when={props.before.error}>
      {(error) => (
        <section class="document-error" aria-label="An error in the document">
          <p class="form-error">
            ✗ The document has an error: <Quoted text={inOneLine(error().message)} most={400} />
          </p>
          <Button class="btn btn-outline btn-sm" onClick={() => studio.showError(props.document, error())}>
            Show It in Write
          </Button>
        </section>
      )}
    </Show>
  );
}

/** Why a run failed when none of its steps did: mostly the engine refused the document. */
export function WhyItFailed(props: { view: RunView }) {
  const why = () => {
    const { run, steps } = props.view;
    return run.status === "failed" && !steps.some(({ status }) => status === "failed") ? run.error : null;
  };
  const hasBegun = () => props.view.steps.some(({ status }) => status !== "waiting");
  return (
    <Show when={why()}>
      {(why) => (
        <section class="why-failed" aria-label="Why it failed">
          <p>{hasBegun() ? "The run failed, and none of its steps did:" : "The run ended before its first step:"}</p>
          <pre class="step-error">{why()}</pre>
        </section>
      )}
    </Show>
  );
}
