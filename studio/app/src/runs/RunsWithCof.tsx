import { DialogDescription } from "@ui-sdk/solid/dialog";
import { For, Show } from "solid-js";
import type { Engines, OnlyInCof } from "../core/core";
import { Quoted } from "../kit/quoted";
import { useStudio } from "../studio";
import { worksOnlyInCof } from "./only-in-cof";

/** So many tools are named in the sentence. */
const NAMED = 3;
const LABELS: Partial<Record<OnlyInCof["kind"], string>> = { adapter: "adapter ", format: "format " };
/** What installs the newest cof, or puts it in place of an older one. */
const INSTALL = "curl -fsSL https://circuitry.studio/install.sh | sh";
const INSTALL_ON_WINDOWS = "py -m pip install -U https://github.com/KenanKStipek/circuitry/archive/refs/heads/main.zip";

const isTool = ({ kind }: OnlyInCof) => kind === "tool";

/** Whether this cof can run a document, or start a run from a step of an earlier one. */
export const canRun = (cof: Engines["cof"], fromAStep = false) =>
  cof !== null && cof.new_enough && (!fromAStep || cof.starts_from_a_step);

/** Whose it is: also a run has what its document doesn’t. */
const whose = ({ kind, only_in_run }: OnlyInCof) => {
  if (!only_in_run) return "Its";
  return kind === "adapter" ? "The run’s" : "The config’s";
};

/** Each of them once, in a sentence for the tools and one for anything else. */
function Reasons(props: { all: OnlyInCof[] }) {
  const tools = () => props.all.filter(isTool);
  const more = () => tools().length - NAMED;
  return (
    <>
      <Show when={tools().length > 0}>
        electricity doesn’t have {tools().length === 1 ? "this tool" : "these tools"} yet:{" "}
        <For each={tools().slice(0, NAMED)}>
          {({ name }, index) => (
            <>
              <Show when={index() > 0}>, </Show>
              <code>{name}</code>
            </>
          )}
        </For>
        <Show when={more() > 0}> and {more()} more</Show>.{" "}
      </Show>
      <For each={props.all.filter((it) => !isTool(it))}>
        {(it) => (
          <>
            {whose(it)} {LABELS[it.kind]}
            <code>{it.name}</code> {worksOnlyInCof(it.name)}.{" "}
          </>
        )}
      </For>
    </>
  );
}

/** The names of steps, in a sentence. */
function Steps(props: { all: string[] }) {
  return (
    <For each={props.all}>
      {(step, index) => (
        <>
          <Show when={index() > 0}>, </Show>
          <Quoted text={step} />
        </>
      )}
    </For>
  );
}

/**
 * That a document runs with cof, and why. Nothing is wrong then, unless there is no cof that can run it: that is
 * said first, with what to do. `cof` is undefined until it is known.
 */
export function RunsWithCof(props: { all: OnlyInCof[]; cof: Engines["cof"] | undefined; fromAStep?: boolean }) {
  const { info } = useStudio();
  const inSteps = () => props.all.filter(({ steps, used }) => steps.length + used.length > 0);
  const missing = () => {
    const { cof } = props;
    if (cof === undefined || canRun(cof, props.fromAStep)) return null;
    if (cof === null) return "cof isn’t installed here, and this one needs it.";
    if (cof.version === null) return `cof at ${cof.place} doesn’t say its version, and this one needs cof.`;
    return `cof ${cof.version} at ${cof.place} is too old ${cof.new_enough ? "to start from a step" : "for the Studio"}, and this one needs cof.`;
  };
  /** One that doesn't even say its version is broken, and a terminal shows how. */
  const isSilent = () => props.cof?.version === null;
  const command = () => {
    if (isSilent()) return "cof --version";
    return info.platform === "windows" ? INSTALL_ON_WINDOWS : INSTALL;
  };
  return (
    <section class="runs-with-cof" aria-label="Why it runs with cof">
      <Show
        when={missing()}
        fallback={
          <DialogDescription>
            <b>This one runs with cof.</b> <Reasons all={props.all} />
          </DialogDescription>
        }
      >
        {(missing) => (
          <>
            {/* It can come after the window was read out. */}
            <DialogDescription class="cof-missing" role="alert">
              ▲ <Quoted text={missing()} most={200} />
            </DialogDescription>
            <p>
              {isSilent()
                ? "Run this in a terminal to see what is wrong with it:"
                : "This installs the newest one. Run it in a terminal, and then open this window again:"}
            </p>
            <p>
              <code class="cof-install">{command()}</code>
            </p>
            <p class="muted">
              <Reasons all={props.all} />
            </p>
          </>
        )}
      </Show>
      <Show when={inSteps().length > 0}>
        <details>
          <summary>Which steps use {inSteps().length === 1 ? "it" : "them"}</summary>
          <dl>
            <For each={inSteps()}>
              {({ name, steps, used }) => (
                <div>
                  <dt>
                    <code>{name}</code>
                  </dt>
                  <dd>
                    <Show when={steps.length > 0}>
                      <p>
                        <Steps all={steps} />
                      </p>
                    </Show>
                    <For each={used}>
                      {({ document, steps }) => (
                        <p>
                          <code>
                            <Quoted text={document} most={120} />
                          </code>
                          : <Steps all={steps} />
                        </p>
                      )}
                    </For>
                  </dd>
                </div>
              )}
            </For>
          </dl>
        </details>
      </Show>
    </section>
  );
}
