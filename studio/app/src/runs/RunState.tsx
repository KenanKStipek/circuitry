import { For, Show } from "solid-js";
import type { RunStatus, RunView } from "../core/core";
import { Button } from "../kit/button";
import { Quoted, visible } from "../kit/quoted";
import { wordsOf } from "../kit/words-of";
import { shortName } from "../models/short-name";
import { useStudio } from "../studio";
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
  return (
    <>
      <span class="faint">·</span>
      <span class={["run-state", status().look]} title={props.run.error === null ? undefined : wordsOf(props.run.error)}>
        <b>
          {status().sign} {status().word}
        </b>{" "}
        <span>{props.run.time ?? timeText(watching.since(props.run.started))}</span>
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
      <Show when={props.run.from ? null : props.run.engine}>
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
      of("running", "starting", "running", "stopping"),
      of("ended", "ended"),
      of("failed", "failed", "lost"),
      of("stopped", "stopped"),
    ];
    return all.filter(({ count }) => count > 0);
  };
  return (
    <For each={counts()} keyed={({ word }) => word}>
      {(status) => (
        <>
          <span class="faint">·</span>
          <span class={["run-state", status().look]}>
            {status().sign} {status().count} {status().word}
          </span>
        </>
      )}
    </For>
  );
}
