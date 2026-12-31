import type { JSX } from "@solidjs/web";
import { createMemo, createSignal, For, Show } from "solid-js";
import type { StepDetail } from "../core/core";
import { SIGNS } from "../drawing/look";
import { Pane } from "../frame/Pane";
import { Button } from "../kit/button";
import { JsonTree } from "../kit/JsonTree";
import { Markdown } from "../kit/Markdown";
import { visible } from "../kit/quoted";
import { Tabs, TabsList, TabsPanel, TabsTab } from "../kit/tabs";
import { timeText } from "../runs/clock";
import { placeOfRow } from "../runs/on-document";
import { aboutWait, silenceOf } from "../runs/silence";
import { useStudio } from "../studio";
import { stayAtEnd } from "./stay-at-end";

const TABS = ["Prompt", "Given", "Reply", "Gave Back", "Reads", "Record"] as const;
type TabName = (typeof TABS)[number];
/** What one comes for, if the tab that was open last isn't there. */
const FIRST: TabName[] = ["Reply", "Gave Back", "Reads", "Record", "Prompt", "Given"];

/** The tab that was chosen by hand, for the next step too. */
const [chosen, setChosen] = createSignal<TabName | null>(null);

/** All of one step: what it was given, what came back, what it read, and how it is in the state. */
export function StepPane(props: { onShowPlan?: (() => void) | undefined }) {
  const { watching } = useStudio();
  const detail = watching.detail;
  return (
    <Pane title="Step" about={watching.following() && watching.canFollow() ? "Following" : undefined}>
      <Show
        when={detail()}
        fallback={
          <p class="muted">{watching.selected() ? "" : watching.canFollow() ? "Nothing has begun yet." : "Select a step."}</p>
        }
      >
        {(detail) => <Detail detail={detail()} onShowPlan={props.onShowPlan} />}
      </Show>
    </Pane>
  );
}

const STATUS_NAMES = {
  waiting: "Not yet",
  running: "Running",
  asks: "Waits for you",
  done: "Done",
  failed: "Failed",
  handled: "Failed, handled",
  skipped: "Skipped",
  "not-taken": "Not taken",
  cancelled: "Cancelled",
};
/** A model that stopped because it was done isn't news. */
const USUAL_FINISH = ["end_turn", "stop", "tool_use", "tool_calls"];

function Detail(props: { detail: StepDetail; onShowPlan?: (() => void) | undefined }) {
  const { watching } = useStudio();
  const detail = () => props.detail;
  const isTool = () => detail().row.kind === "tool";
  // The row in the view is news sooner than the detail.
  const row = createMemo(() => watching.run()?.steps.find(({ id }) => id === detail().row.id) ?? detail().row);
  const now = () => watching.since(watching.run()?.run.started ?? null);
  const time = () => {
    const { status, started } = row();
    if (status !== "running" && status !== "asks") return row().time;
    return started === null ? null : timeText(now() - started);
  };
  const silence = createMemo(() => silenceOf(row(), now()));
  const wait = createMemo(() => aboutWait(row(), detail().wait, now()));
  const tokens = () => {
    const { sent, received, cached } = detail();
    if (row().tokens)
      return (
        [[sent, received].filter(Boolean).join(" "), row().tokens].filter(Boolean).join(" · ") + (cached ? ` ${cached}` : "")
      );
    return row().status === "running" && detail().prompt !== null ? "counting" : null;
  };
  const by = () =>
    visible([detail().row.kind, [detail().provider, detail().model].filter(Boolean).join(" / ")].filter(Boolean).join(" · "));

  const passes = createMemo(() => watching.run()?.steps.filter(({ step }) => step !== null && step === row().step) ?? []);
  const at = () => passes().findIndex(({ id }) => id === row().id);
  const goBy = (by: number) => {
    const next = passes()[at() + by];
    if (next?.step) watching.select(next.step, next.id);
  };

  const tabs = createMemo(
    (): TabName[] => {
      const { prompt, reply, parameters, output, record, is_part } = detail();
      const has: Record<TabName, boolean> = {
        Prompt: prompt !== null,
        Given: parameters !== null,
        Reply: reply !== null || is_part || (prompt !== null && !isTool()),
        "Gave Back": output !== null || isTool(),
        Reads: true,
        Record: record !== null,
      };
      return TABS.filter((tab) => has[tab]);
    },
    { equals: (one, other) => one.join() === other.join() },
  );
  const tab = () => (chosen() && tabs().includes(chosen()!) ? chosen()! : FIRST.find((name) => tabs().includes(name))!);

  return (
    <>
      <p class="step-names">
        <For each={detail().names}>
          {(name, index) => (
            <>
              <Show when={index() > 0}>
                <span class="faint"> › </span>
              </Show>
              <span class={{ last: index() === detail().names.length - 1 }}>{name}</span>
            </>
          )}
        </For>
        <Show when={passes().length > 1}>
          <span class="step-passes">
            <Button class="btn btn-ghost btn-sm" aria-label="The time before" disabled={at() <= 0} onClick={() => goBy(-1)}>
              ‹
            </Button>
            <span class="muted">
              {at() + 1} of {passes().length}
            </span>
            <Button
              class="btn btn-ghost btn-sm"
              aria-label="The next time"
              disabled={at() >= passes().length - 1}
              onClick={() => goBy(1)}
            >
              ›
            </Button>
          </span>
        </Show>
      </p>
      <Show when={detail().description}>
        <p class="muted step-about">{detail().description}</p>
      </Show>
      <dl class="facts">
        <dt>Status</dt>
        <dd>
          <span class={["step-status", row().status]}>
            {SIGNS[row().status]} {STATUS_NAMES[row().status]}
          </span>
          <Show when={row().status === "running" && silence() === null && row().line}> · {row().line}</Show>
          <Show when={time()}> · {time()}</Show>
          <Show when={detail().finish && !USUAL_FINISH.includes(detail().finish!)}>
            <span class="is-stopped"> · ended by {detail().finish}</span>
          </Show>
        </dd>
        <Show when={row().question?.answered}>
          {(answered) => (
            <>
              <dt>Answered</dt>
              <dd>
                {answered()}
                <Show when={row().question?.waited}>{(waited) => <span class="muted"> · it waited {waited()}</span>}</Show>
              </dd>
            </>
          )}
        </Show>
        <dt>By</dt>
        <dd title={by()}>{by()}</dd>
        <Show when={tokens()}>
          <dt>Tokens</dt>
          <dd class={{ muted: row().tokens === null }}>{tokens()}</dd>
        </Show>
        <Show when={row().cost}>
          <dt>Cost</dt>
          <dd>{row().cost}</dd>
        </Show>
        <Show when={detail().attempts.length > 1}>
          <dt>Tried</dt>
          <dd class="step-attempts">
            <For each={detail().attempts}>
              {({ succeeded, provider, model, error, tokens }) => (
                <div title={error ?? undefined}>
                  <span class={succeeded ? "is-done" : "is-failed"}>{succeeded ? "✓" : "✗"}</span>{" "}
                  {[[provider, model].filter(Boolean).join(" / "), tokens, error].filter(Boolean).join(" · ")}
                </div>
              )}
            </For>
          </dd>
        </Show>
      </dl>
      <Show when={silence()}>{(silence) => <p class="step-wait">Nothing has come from the model for {silence()}.</p>}</Show>
      <Show when={wait()}>
        {(about) => (
          <div class="step-wait">
            <Markdown text={about()} />
          </div>
        )}
      </Show>
      <Show when={row().error}>
        <pre class="step-error">{row().error}</pre>
      </Show>
      <Show when={props.onShowPlan}>
        {(show) => (
          <Button class="btn btn-outline btn-sm step-to-plan" onClick={() => show()()}>
            Show the Plan
          </Button>
        )}
      </Show>
      <Tabs class="step-tabs" value={tab()} onValueChange={(tab) => tab && setChosen(tab as TabName)}>
        <TabsList class="inner-tabs" aria-label="About the step">
          <For each={tabs()}>
            {(name) => (
              <TabsTab class="inner-tab" value={name}>
                {name}
              </TabsTab>
            )}
          </For>
        </TabsList>
        <For each={tabs()}>
          {(name) => (
            <TabsPanel class="tab-scroll" value={name}>
              <Content tab={name} detail={detail()} />
            </TabsPanel>
          )}
        </For>
      </Tabs>
    </>
  );
}

function Content(props: { tab: TabName; detail: StepDetail }) {
  const detail = () => props.detail;
  const contents: Record<TabName, () => JSX.Element> = {
    Prompt: () => <pre class="whole">{detail().prompt}</pre>,
    Given: () => <JsonTree text={detail().parameters ?? ""} />,
    Record: () => <JsonTree text={detail().record ?? ""} />,
    Reads: () => <Reads detail={detail()} />,
    Reply: () => <Reply detail={detail()} />,
    "Gave Back": () => (
      <Show when={detail().output?.text} fallback={<p class="muted">{detail().is_part ? "Nothing yet." : "Nothing."}</p>}>
        {(text) => (
          <Show when={detail().output?.is_json} fallback={<pre class="whole">{text()}</pre>}>
            <JsonTree text={text()} />
          </Show>
        )}
      </Show>
    ),
  };
  return <>{contents[props.tab]()}</>;
}

function Reply(props: { detail: StepDetail }) {
  const { row, reply, is_part } = {
    row: () => props.detail.row,
    reply: () => props.detail.reply,
    is_part: () => props.detail.is_part,
  };
  const nothing = () => {
    if (row().status === "running") return row().line === "writing" ? "" : "It hasn’t written anything yet.";
    return row().status === "waiting" ? "Not yet." : "Nothing came back.";
  };
  return (
    // Only what is still written is read from its end.
    <div ref={stayAtEnd(() => (is_part() ? (reply()?.text ?? "") : null))}>
      <Show when={reply()?.text} fallback={<p class="muted">{nothing()}</p>}>
        {(text) => (
          <Show when={reply()?.is_json && !is_part()} fallback={<Markdown text={text()} isWriting={is_part()} />}>
            <JsonTree text={text()} />
          </Show>
        )}
      </Show>
    </div>
  );
}

function Reads(props: { detail: StepDetail }) {
  const { watching } = useStudio();
  const go = (id: string) => {
    const place = placeOfRow(watching.run()!, id);
    if (place) watching.select(place.step, id);
  };
  return (
    <dl class="reads">
      <For each={props.detail.reads} fallback={<p class="muted">It reads nothing that the run wrote.</p>}>
        {({ reference, row, short, size }) => (
          <div>
            <dt>
              <Show when={row} fallback={<code class="read">{reference}</code>}>
                {(row) => (
                  <Button class="read leads" title="Go to the step that wrote it" onClick={() => go(row())}>
                    {reference}
                  </Button>
                )}
              </Show>
              <span class="faint">{size}</span>
            </dt>
            <dd>{short}</dd>
          </div>
        )}
      </For>
    </dl>
  );
}
