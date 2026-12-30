import { For, Show } from "solid-js";
import type { RunStatus, RunView } from "../core/core";
import { Button } from "../kit/button";
import { Quoted, visible } from "../kit/quoted";
import { wordsOf } from "../kit/words-of";
import { shortName } from "../models/short-name";
import { useStudio } from "../studio";
import { waitText } from "../questions/wait-text";
import { timeText } from "./clock";
import { RUN_STATUS } from "./status";

/**
 * `● Running 37.5s · electricity · qwen3:8b`, after the run's name in the window's first line. For the engine there is no room
 * beside the run that it goes on in: `from pebbly-larch`.
 */
export function RunState(props: { run: RunView["run"] }) {
  const studio = useStudio();
  const { watching } = studio;
  const status = () => RUN_STATUS[props.run.status];
  /** How long it took, how long it goes by now, or how long it has waited for the person. */
  const time = () => {
    const { time, started, paused } = props.run;
    if (time !== null) return time;
    const since = watching.since(started);
    const waits = props.run.status === "waits" || props.run.status === "paused";
    return waits && paused?.since != null ? waitText(since - paused.since) : timeText(since);
  };
  /** The run that was put aside and that this one goes on with, or the one that has gone on with this one. */
  const otherRun = () => {
    const { goes_on_with, went_on_in } = props.run;
    return went_on_in !== null ? `in ${went_on_in}` : goes_on_with !== null ? `goes on with ${goes_on_with}` : null;
  };
  return (
    <>
      <span class="faint">·</span>
      <span class={["run-state", status().look]} title={props.run.error === null ? undefined : wordsOf(props.run.error)}>
        <b>
          {status().sign} {status().word}
        </b>{" "}
        <span>{time()}</span>
      </span>
      <Show when={props.run.from}>
        <>
          <span class="faint">·</span>
          <Show when={watching.earlier()} fallback={<span class="run-from">from {watching.earlierName()}</span>}>
            {(earlier) => (
              <Button class="run-from" title={`Open ${earlier().name}`} onClick={() => studio.openRun(earlier().id)}>
                from {earlier().name}
              </Button>
            )}
          </Show>
        </>
      </Show>
      <Show when={props.run.from ? null : otherRun()}>
        {(words) => (
          <>
            <span class="faint">·</span>
            <span class="run-from">{words()}</span>
          </>
        )}
      </Show>
      <Show when={props.run.from || otherRun() ? null : props.run.engine}>
        {(engine) => (
          <>
            <span class="faint">·</span>
            <span class="run-engine">{engine()}</span>
          </>
        )}
      </Show>
      <Show when={props.run.model}>
        {(model) => (
          <span class="run-model" title={visible(model())}>
            <span class="faint">·</span> <Quoted text={shortName(model())} most={32} />
          </span>
        )}
      </Show>
    </>
  );
}

/** `? Waits for You 3m12s`: the way to a question from wherever one is, unless it is in what one looks at. */
export function QuestionsButton() {
  const studio = useStudio();
  const { answering, watching } = studio;
  const all = () => answering.questions();
  const isShown = () => {
    // There they are on top of the list.
    if (studio.screen() === "runs") return false;
    const run = ["flow", "store"].includes(studio.screen()) ? watching.run()?.run : undefined;
    return all().length > (run?.status === "waits" || run?.status === "paused" ? run.questions : 0);
  };
  const isOne = () => all().length === 1;
  const words = () => (isOne() ? "Waits for You" : "Questions Wait for You");
  const number = () => (isOne() ? waitText(watching.clock() - Date.parse(all()[0]!.asked_at)) : all().length);
  return (
    <Show when={isShown()}>
      <Button
        class="questions-button"
        title="Go to the question that has waited longest"
        aria-label={isOne() ? words() : `${all().length} ${words()}`}
        aria-keyshortcuts="a"
        onClick={() => studio.nextQuestion()}
      >
        <b>?</b>
        <span class={{ "is-first": !isOne() }}>{number()}</span>
        <span class="questions-words">{words()}</span>
      </Button>
    </Show>
  );
}

/** `● 2 Running · ✓ 1 Ended`: how many of the runs that go, and of those that ended lately. */
export function RunCounts() {
  const { watching } = useStudio();
  const counts = () => {
    const lines = (watching.list()?.lines ?? []).filter(({ group }) => group !== "earlier");
    const of = (status: RunStatus, ...all: RunStatus[]) => ({
      ...RUN_STATUS[status],
      count: lines.filter((line) => all.includes(line.status)).length,
    });
    const all = [
      of("waits", "waits"),
      of("paused", "paused"),
      of("running", "starting", "running", "stopping"),
      of("ended", "ended"),
      of("failed", "failed", "lost"),
      of("stopped", "stopped"),
      of("went_on", "went_on"),
    ];
    return all.filter(({ count }) => count > 0);
  };
  return (
    <For each={counts()} keyed={({ word }) => word}>
      {(status) => (
        <>
          <span class="faint">·</span>
          <span class={["run-state", status().look]} title={status().word}>
            {status().sign} {status().count}{" "}
            <span class="count-word">{status().count > 1 ? status().word.replace("Waits", "Wait") : status().word}</span>
          </span>
        </>
      )}
    </For>
  );
}
