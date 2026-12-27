import { createMemo, createSignal, For, Show } from "solid-js";
import type { ValueDetail } from "../core/core";
import { Pane } from "../frame/Pane";
import { Button } from "../kit/button";
import { JsonTree } from "../kit/JsonTree";
import { Markdown } from "../kit/Markdown";
import { Quoted, shortened, visible } from "../kit/quoted";
import { Tabs, TabsList, TabsPanel, TabsTab } from "../kit/tabs";
import { wordsOf } from "../kit/words-of";
import { useStudio } from "../studio";
import { allSteps, readersOf, readersOfInput } from "../write/steps";

const TABS = ["Text", "Raw", "Record"] as const;
type TabName = (typeof TABS)[number];
/** A longer text isn't read as Markdown or as a tree: it would take too long. */
const LONG = 200_000;

/** The value that is selected in the Store, whole. */
export function ValuePane() {
  const studio = useStudio();
  const { watching } = studio;
  const about = () => watching.value()?.names.join(" › ");
  return (
    <Pane title="Value" about={about()}>
      <Show when={watching.value()} fallback={<p class="muted">{watching.selectedValue() === null ? "Select a value." : ""}</p>}>
        {(detail) => <Detail detail={detail()} />}
      </Show>
    </Pane>
  );
}

function Detail(props: { detail: ValueDetail }) {
  const studio = useStudio();
  const { watching } = studio;
  const detail = () => props.detail;
  const row = createMemo(() => watching.run()?.steps.find(({ id }) => id === detail().id));
  const readers = createMemo(() => {
    const outline = watching.document()?.outline;
    if (!outline) return [];
    const input = /^input\.(.+)$/.exec(detail().id)?.[1];
    if (input) return readersOfInput(outline, input);
    return row()?.step ? readersOf(outline, row()!.step!) : [];
  });
  /** Its step in the document, if the text of it is still in the open folder. A step that a model wrote is in no file. */
  const written = createMemo(() => {
    const { file, outline } = watching.document() ?? {};
    const steps = file && outline ? allSteps(outline.steps) : [];
    return steps.find(({ step }) => step.document_path === row()?.step && step.file === null)?.step.document_path;
  });

  const [chosen, setChosen] = createSignal<TabName | null>(null);
  const tabs = createMemo(
    (): TabName[] => {
      const { value, record } = detail();
      const has: Record<TabName, boolean> = {
        Text: value !== null && value.text.length <= LONG,
        Raw: value !== null,
        Record: record !== null,
      };
      return TABS.filter((tab) => has[tab]);
    },
    { equals: (one, other) => one.join() === other.join() },
  );
  const tab = () => (chosen() && tabs().includes(chosen()!) ? chosen()! : (tabs()[0] ?? null));
  const images = createMemo(() => detail().images, { equals: (one, other) => one.join("\n") === other.join("\n") });

  return (
    <>
      <dl class="facts">
        <Show when={detail().by}>
          <dt>By</dt>
          <dd title={detail().by!}>{detail().by}</dd>
        </Show>
        <Show when={detail().written}>
          <dt>Written</dt>
          <dd>
            {detail().written}
            <Show when={detail().took}> · took {detail().took}</Show>
          </dd>
        </Show>
        <dt>Holds</dt>
        <dd class={{ "is-failed": detail().failed }}>{detail().holds}</dd>
        <Show when={readers().length > 0}>
          <dt>Read by</dt>
          <dd class="value-readers">
            <For each={readers()}>
              {({ id, box, words }) => (
                <Show when={id} fallback={<span>{words}</span>}>
                  <Button class="leads" title="Show it in the Flow" onClick={() => studio.showInFlow(box)}>
                    {words}
                  </Button>
                </Show>
              )}
            </For>
          </dd>
        </Show>
      </dl>
      <Show when={detail().failed && row()?.error}>
        <pre class="step-error">{row()!.error}</pre>
      </Show>
      <Show when={detail().reference}>
        {(reference) => (
          <section class="value-reference" aria-label="To use it in another step">
            <h3 class="sub">To use it in another step</h3>
            <Button title="Copy it (y)" onClick={() => studio.copyText(reference(), reference())}>
              {reference()}
            </Button>
            <Show when={detail().only_in_expressions}>
              <p class="muted">A template can’t name it. This expression works in if, while and expect.</p>
            </Show>
            <Show when={detail().usable_after}>
              {(phase) => <p class="muted">A later step can use it once {phase()} has finished.</p>}
            </Show>
          </section>
        )}
      </Show>
      <For each={images()}>{(name, which) => <Picture id={detail().id} name={name} which={which()} />}</For>
      <Show when={tabs().length > 0}>
        <Tabs class="step-tabs value-tabs" value={tab()} onValueChange={(tab) => tab && setChosen(tab as TabName)}>
          <TabsList class="inner-tabs" aria-label="The value">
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
      </Show>
      <Show when={written()}>
        {(step) => (
          <div class="pane-actions">
            <Button class="btn btn-outline" onClick={() => studio.showInText(step())}>
              Show in Text
            </Button>
          </div>
        )}
      </Show>
    </>
  );
}

function Content(props: { tab: TabName; detail: ValueDetail }) {
  const value = () => props.detail.value;
  return (
    <>
      <Show when={props.tab === "Text" && value()}>
        {(value) => (
          <Show when={value().is_json} fallback={<Markdown text={value().text} />}>
            <JsonTree text={value().text} />
          </Show>
        )}
      </Show>
      <Show when={props.tab === "Raw" && value()}>{(value) => <pre class="whole">{value().text}</pre>}</Show>
      <Show when={props.tab === "Record" && props.detail.record}>{(record) => <JsonTree text={record()} />}</Show>
    </>
  );
}

/** A picture that the value names. It is read from the disk only when somebody wants to see it. */
function Picture(props: { id: string; name: string; which: number }) {
  const studio = useStudio();
  const [address, setAddress] = createSignal<string | null>(null);
  const [error, setError] = createSignal<string | null>(null);
  const show = async () => {
    const run = studio.watching.run()!.run.id;
    try {
      const found = await studio.runImage(run, props.id, props.which);
      setAddress(found);
      setError(found === null ? `${visible(shortened(props.name, 80))} isn’t there any more` : null);
    } catch (error) {
      setError(wordsOf(error));
    }
  };
  return (
    <div class="value-picture">
      <Show
        when={address()}
        fallback={
          <Button class="btn btn-outline btn-sm" onClick={show}>
            Show <Quoted text={props.name} />
          </Button>
        }
      >
        {(address) => <img src={address()} alt={visible(props.name)} />}
      </Show>
      <Show when={error()}>
        <p class="is-failed" role="alert">
          {error()}
        </p>
      </Show>
    </div>
  );
}
