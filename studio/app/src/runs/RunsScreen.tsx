import { createEffect, createMemo, For, onSettled, Show } from "solid-js";
import type { Questions, RunLine } from "../core/core";
import { SIGNS, STATUS_WORDS } from "../drawing/look";
import { Pane } from "../frame/Pane";
import { Split } from "../frame/Split";
import { Button } from "../kit/button";
import { Quoted, visible } from "../kit/quoted";
import { takeFocus } from "../kit/take-focus";
import { shortName } from "../models/short-name";
import { QuestionPane } from "../questions/QuestionPane";
import { waitText } from "../questions/wait-text";
import { EmptyScreen } from "../screens/EmptyScreen";
import { useStudio } from "../studio";
import { timeText } from "./clock";
import { RUN_STATUS } from "./status";

const GROUPS = [
  { group: "running", name: "Running" },
  { group: "finished", name: "Finished" },
  { group: "earlier", name: "Earlier" },
] as const;

/** The runs of this computer, whoever started them, and what one can open. */
export function RunsScreen() {
  const studio = useStudio();
  const { watching, answering } = studio;
  const hasLines = () => watching.list()?.lines.length || answering.questions().length > 0 || answering.trouble() !== null;
  createEffect(studio.questionHere, (id) => answering.show(id));
  return (
    <Show when={hasLines()} fallback={<EmptyScreen tab="runs" />}>
      <Show
        when={studio.questionHere()}
        fallback={
          <Split
            id="runs"
            parts={[
              { name: "Documents", size: 23, min: "240px", content: () => <DocumentsPane /> },
              { name: "Runs", size: 77, min: "560px", content: () => <RunsPane /> },
            ]}
          />
        }
      >
        {(id) => (
          <Split
            id="runs-question"
            parts={[
              { name: "Runs", size: 62, min: "420px", content: () => <RunsPane /> },
              { name: "Question", size: 38, min: "340px", content: () => <QuestionPane id={id()} /> },
            ]}
          />
        )}
      </Show>
    </Show>
  );
}

function DocumentsPane() {
  const studio = useStudio();
  const documents = () =>
    (studio.folder() ? (studio.writing.folder()?.files ?? []) : []).filter(({ kind }) => kind === "document");
  return (
    <Pane title="Documents">
      <Show when={studio.recentDocuments().length > 0}>
        <h3 class="sub">Lately</h3>
        <div class="run-documents">
          <For each={studio.recentDocuments()}>
            {(document) => (
              <Button
                class="tree-row"
                title={`${document.folder}/${document.path}`}
                onClick={() => studio.openRecentDocument(document)}
              >
                <span class="tree-sign">·</span>
                <span class="tree-name">{document.path}</span>
                <span class="tree-aside">{document.folder_name}</span>
              </Button>
            )}
          </For>
        </div>
      </Show>
      <Show when={documents().length > 0}>
        <h3 class="sub">In {studio.writing.folder()?.name}</h3>
        <div class="run-documents">
          <For each={documents()}>
            {({ path }) => (
              <Button
                class="tree-row"
                title={path}
                onClick={() => {
                  studio.show("write");
                  return studio.writing.openFile(path);
                }}
              >
                <span class="tree-sign">·</span>
                <span class="tree-name">{path}</span>
              </Button>
            )}
          </For>
        </div>
      </Show>
      <Show when={studio.recentFolders().length > 0}>
        <h3 class="sub">Other Folders</h3>
        <div class="run-documents">
          <For each={studio.recentFolders()}>
            {(path) => (
              <Button class="tree-row" title={path} onClick={() => studio.openRecentFolder(path)}>
                <span class="tree-sign">·</span>
                <span class="tree-name">{path}</span>
              </Button>
            )}
          </For>
        </div>
      </Show>
      <div class="pane-actions">
        <Button class="btn btn-outline btn-sm" onClick={() => studio.openFolder()}>
          Open a Folder…
        </Button>
        <Button class="btn btn-ghost btn-sm" onClick={() => studio.openRunFiles()}>
          Open a Run’s Files…
        </Button>
      </div>
    </Pane>
  );
}

const optionId = (id: string) => `run-${id}`;

function RunsPane() {
  const studio = useStudio();
  const { watching, answering } = studio;
  let listbox!: HTMLDivElement;
  const lines = createMemo(() => watching.list()?.lines ?? []);
  const ids = createMemo(() => [...answering.questions(), ...lines()].map(({ id }) => id));
  const move = (by: number) => {
    const next = ids()[Math.min(Math.max(ids().indexOf(watching.line() ?? "") + by, 0), ids().length - 1)];
    if (next === undefined) return;
    watching.selectLine(next);
    document.getElementById(optionId(next))?.scrollIntoView({ block: "nearest" });
  };
  const steps: Record<string, number> = { ArrowDown: 1, ArrowUp: -1, PageDown: 10, PageUp: -10, End: Infinity, Home: -Infinity };
  onSettled(() => takeFocus(listbox));
  return (
    <Pane title="Runs" about="On This Computer, from the Studio, osi and the Terminal">
      <Show when={answering.trouble()}>
        {(trouble) => (
          <p class="form-error runs-trouble" role="alert">
            ✗ The questions of the runs can’t be read: <Quoted text={trouble()} most={400} />
          </p>
        )}
      </Show>
      <div
        ref={(element) => (listbox = element)}
        class="runs"
        role="listbox"
        aria-label="Runs"
        tabindex="0"
        aria-activedescendant={watching.line() === null ? undefined : optionId(watching.line()!)}
        onKeyDown={(event) => {
          if (event.metaKey || event.ctrlKey || event.altKey) return;
          const by = steps[event.key];
          if (by !== undefined) move(by);
          else if (event.key === "Enter" && watching.line() !== null) void studio.openLine(watching.line()!);
          else return;
          event.preventDefault();
        }}
      >
        <Show when={answering.questions().length > 0}>
          <div role="group" aria-label="Waiting for You">
            <h3 class="sub">Waiting for You</h3>
            <For each={answering.questions()} keyed={(question) => question.id}>
              {(question) => <Question question={question()} />}
            </For>
          </div>
        </Show>
        <For each={GROUPS}>
          {({ group, name }) => {
            const own = createMemo(() => lines().filter((line) => line.group === group));
            return (
              <Show when={own().length > 0}>
                <div role="group" aria-label={name}>
                  <h3 class="sub">{name}</h3>
                  <For each={own()} keyed={(line) => line.id}>
                    {(line) => <Line line={line()} />}
                  </For>
                </div>
              </Show>
            );
          }}
        </For>
      </div>
    </Pane>
  );
}

/** What is said of a run at the end of its line. */
export function lastWords(line: RunLine): string {
  if (line.failed_in) return `failed in ${visible(line.failed_in)}`;
  if (line.status === "waits") return "waits for you";
  if (line.questions > 0) return `with ${line.questions} question${line.questions === 1 ? "" : "s"}`;
  if (line.group === "running") return line.eta ? `ETA ${line.eta}` : line.status === "stopping" ? "stopping" : "";
  const how = line.status === "ended" ? "ok" : RUN_STATUS[line.status].word.toLowerCase();
  return line.group === "finished" && line.ended ? `ended ${line.ended} · ${how}` : how;
}

/** What a run asks, and since when. A click goes to where it is answered. */
function Question(props: { question: Questions["questions"][number] }) {
  const studio = useStudio();
  const { watching } = studio;
  const isSelected = () => watching.line() === props.question.id;
  /** What happens if nobody answers. */
  const end = () => {
    const { countdown } = props.question;
    if (!countdown?.ends_at) return "";
    const left = waitText(Date.parse(countdown.ends_at) - watching.clock());
    return `${countdown.fails ? "fails" : "defaults"} in ${left}`;
  };
  return (
    <div
      id={optionId(props.question.id)}
      class={["run", "is-waiting", { selected: isSelected() }]}
      role="option"
      aria-selected={isSelected() ? "true" : "false"}
      onClick={() => studio.goToQuestion(props.question.id)}
    >
      <div class="run-line is-question">
        <span class="run-sign" aria-hidden="true">
          ?
        </span>
        <span class="run-name" title={visible(props.question.title)}>
          {visible(props.question.title)}
        </span>
        <span>{props.question.run_name}</span>
        <span>{props.question.document}</span>
        <span class="run-number">{waitText(watching.clock() - Date.parse(props.question.asked_at))}</span>
        <span class="run-end">{end()}</span>
      </div>
    </div>
  );
}

function Line(props: { line: RunLine }) {
  const studio = useStudio();
  const { watching } = studio;
  const line = () => props.line;
  const isSelected = () => watching.line() === line().id;
  const status = () => RUN_STATUS[line().status];
  return (
    <div
      id={optionId(line().id)}
      class={["run", line().group, status().look, { selected: isSelected() }]}
      role="option"
      aria-selected={isSelected() ? "true" : "false"}
      onClick={() => watching.selectLine(line().id)}
      onDblClick={() => studio.openLine(line().id)}
    >
      <div class="run-line">
        <span class="run-sign" title={status().word}>
          {status().sign}
          <span class="sr-only">{status().word}</span>
        </span>
        <span class="run-name">{line().name}</span>
        <span class="run-document">{line().document}</span>
        <span class="run-model" title={visible(line().model ?? "")}>
          <Quoted text={shortName(line().model ?? "")} />
        </span>
        <span class="run-number">{line().time ?? timeText(watching.since(line().started))}</span>
        <span class="run-number">{line().tokens}</span>
        <span class="run-number run-cost">{line().cost ?? "—"}</span>
        <span class="run-number run-effects">{line().effects}</span>
        <span class="run-end" title={line().engine}>
          {lastWords(line())}
        </span>
      </div>
      <Show when={line().group === "running" && line().phases.length > 0}>
        <ol class="run-phases">
          <For each={line().phases} keyed={(phase) => phase.id}>
            {(phase) => (
              <li class={phase().status}>
                <div>
                  <span class="phase-sign" title={STATUS_WORDS[phase().status]}>
                    {SIGNS[phase().status]}
                  </span>{" "}
                  {phase().name}
                  <small>
                    {phase().status === "running"
                      ? timeText(watching.since(line().started) - (phase().started ?? 0))
                      : (phase().time ?? phase().usual)}
                  </small>
                </div>
              </li>
            )}
          </For>
        </ol>
      </Show>
    </div>
  );
}
