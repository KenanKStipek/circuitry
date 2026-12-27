import { createSignal, Match, onSettled, Show, Switch } from "solid-js";
import { Button } from "../kit/button";
import { Dialog } from "../kit/dialog";
import { useStudio } from "../studio";
import type { ThemeQuestion } from "./own-themes";

type Asked<Kind extends ThemeQuestion["kind"]> = Extract<ThemeQuestion, { kind: Kind }>;
const messageOf = (problem: unknown) => String(problem instanceof Error ? problem.message : problem);

/** What is asked about a theme of one's own: its name, whether it goes, whether its comments go. */
export function ThemeDialog() {
  const studio = useStudio();
  const asked = <Kind extends ThemeQuestion["kind"]>(kind: Kind) => {
    const question = studio.own.asked();
    return question?.kind === kind ? (question as Asked<Kind>) : undefined;
  };
  const title = () =>
    asked("name")?.title ?? (asked("delete") ? "Delete the Theme?" : asked("comments") ? "Save Without the Comments?" : "");
  return (
    <Dialog open={studio.own.asked() !== null} onClose={() => studio.own.stopAsking()} title={title()} class="leave">
      <Switch>
        <Match when={asked("name")}>{(question) => <NameForm question={question()} />}</Match>
        <Match when={asked("delete")}>{(question) => <DeleteForm question={question()} />}</Match>
        <Match when={asked("comments")}>{(question) => <CommentsForm question={question()} />}</Match>
      </Switch>
    </Dialog>
  );
}

function Cancel() {
  const studio = useStudio();
  return (
    <Button class="btn btn-ghost" onClick={() => studio.own.stopAsking()}>
      Cancel
    </Button>
  );
}

function NameForm(props: { question: Asked<"name"> }) {
  const [typed, setTyped] = createSignal<string | null>(null);
  const name = () => typed() ?? props.question.first;
  const [error, setError] = createSignal<string | null>(null);
  let field!: HTMLInputElement;
  onSettled(() => field.select());
  const act = async () => {
    try {
      await props.question.act(name().trim());
    } catch (problem) {
      setError(messageOf(problem));
    }
  };
  return (
    <form
      onSubmit={(event) => {
        event.preventDefault();
        void act();
      }}
    >
      <label class="sub" for="theme-name">
        Name
      </label>
      <input
        ref={(element) => (field = element)}
        id="theme-name"
        class="palette-input"
        autofocus
        autocomplete="off"
        spellcheck="false"
        value={name()}
        aria-invalid={error() ? "true" : undefined}
        aria-describedby={error() ? "theme-name-error" : undefined}
        onInput={(event) => {
          setTyped(event.currentTarget.value);
          setError(null);
        }}
      />
      <Show when={error()}>
        <p id="theme-name-error" class="form-error" role="alert">
          {error()}
        </p>
      </Show>
      <div class="pane-actions">
        <Button class="btn btn-primary" type="submit">
          {props.question.button}
        </Button>
        <Cancel />
      </div>
    </form>
  );
}

function DeleteForm(props: { question: Asked<"delete"> }) {
  const studio = useStudio();
  const [error, setError] = createSignal<string | null>(null);
  return (
    <>
      <p>
        The file of <b>{props.question.theme.name}</b> goes to the trash. osi doesn’t have the theme any more either.
      </p>
      <Show when={error()}>
        <p class="form-error" role="alert">
          {error()}
        </p>
      </Show>
      <div class="pane-actions">
        <Button
          class="btn btn-primary"
          data-press="off"
          onClick={() => studio.deleteTheme(props.question.theme).catch((problem: unknown) => void setError(messageOf(problem)))}
        >
          Delete
        </Button>
        <Cancel />
      </div>
    </>
  );
}

function CommentsForm(props: { question: Asked<"comments"> }) {
  const studio = useStudio();
  return (
    <>
      <p>
        Somebody wrote comments in the file of <b>{props.question.theme.name}</b>. They are lost when it is saved here. A copy
        leaves the file as it is.
      </p>
      <div class="pane-actions">
        <Button class="btn btn-primary" autofocus onClick={() => studio.copyTheme()}>
          Make a Copy…
        </Button>
        <Button class="btn btn-outline" data-press="off" onClick={() => studio.own.saveAnyway()}>
          Save Anyway
        </Button>
        <Cancel />
      </div>
    </>
  );
}
