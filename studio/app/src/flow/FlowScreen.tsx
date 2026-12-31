import { createEffect, createMemo, createSignal, For, Show } from "solid-js";
import { Drawing } from "../drawing/Drawing";
import type { StepId } from "../drawing/overlay";
import { Pane } from "../frame/Pane";
import { Split, type SplitPart } from "../frame/Split";
import { Drawer } from "../kit/drawer";
import { Quoted } from "../kit/quoted";
import { overlayOf } from "../runs/on-document";
import { RUN_STATUS } from "../runs/status";
import { WhyItFailed } from "../runs/WhyRefused";
import { QuestionPane } from "../questions/QuestionPane";
import { EmptyScreen } from "../screens/EmptyScreen";
import { useStudio } from "../studio";
import { DecisionPane } from "./DecisionPane";
import { passOf } from "./goes-on";
import { OwnValuePane } from "./OwnValuePane";
import { RunOutline } from "./RunOutline";
import { aboutOf, type About } from "./places";
import { PlanPane } from "./PlanPane";
import { StoryPane } from "./StoryPane";
import { StepPane } from "./StepPane";
import { TimelinePane } from "./TimelinePane";

/** The run that is open, on the document that made it. */
export function FlowScreen() {
  const { watching } = useStudio();
  return (
    <Show when={watching.run() !== null} fallback={<EmptyScreen tab="flow" />}>
      <Flow />
    </Show>
  );
}

/** The steps of a used document that changed since the run wouldn't be those that ran, and one that is gone has none.
 *  A run that was started in a terminal may also have found it from the folder of that terminal, which isn't known. */
function LeftOut(props: { all: string[] }) {
  return (
    <Show when={props.all.length > 0}>
      <p class="muted left-out">
        {props.all.length === 1
          ? "This document has changed since the run, is gone, or"
          : "These documents have changed since the run, are gone, or"}{" "}
        can’t be found from here, so {props.all.length === 1 ? "its" : "their"} steps aren’t shown:{" "}
        <For each={props.all}>
          {(name, index) => (
            <>
              <Show when={index() > 0}>, </Show>
              <Quoted text={name} />
            </>
          )}
        </For>
      </p>
    </Show>
  );
}

function Flow() {
  const studio = useStudio();
  const { watching } = studio;
  const view = () => watching.run()!;
  const outline = () => watching.document()?.outline;
  // The pictures of a run that goes are drawn from the clock, but only what it says differently is drawn again.
  const overlay = createMemo(() => {
    const document = outline();
    return document && overlayOf(document, view(), watching.since(view().run.started));
  });
  const about = createMemo((): About => aboutOf(outline(), view(), watching.selected()));
  /** The plan that was chosen by hand, and whether its step is shown as any other. */
  const [plan, setPlan] = createSignal<string | null>(null);
  const [asStep, setAsStep] = createSignal(false);
  createEffect(
    () => watching.selected(),
    () => void setAsStep(false),
  );
  /** The step where the run began has its value from the person. */
  const isOwnValue = () => {
    const { from } = view().run;
    return Boolean(from?.is_edited) && watching.selected()?.row === from?.step;
  };
  const kind = createMemo(() => {
    if (isOwnValue()) return "value";
    return about().kind === "plan" && asStep() ? "step" : about().kind;
  });

  const aboutA = <K extends About["kind"]>(wanted: K) =>
    createMemo(() => (kind() === wanted ? (about() as Extract<About, { kind: K }>) : undefined));
  const [decision, plans] = [aboutA("decision"), aboutA("plan")];

  const document: SplitPart = { name: "Document", size: 15, min: "200px", content: () => <RunOutline overlay={overlay()} /> };
  const middle: SplitPart = {
    name: "Flow",
    size: 57,
    min: "340px",
    content: () => (
      <Split
        id="flow-middle"
        orientation="vertical"
        parts={[
          { name: "Flow", size: 80, min: "160px", content: FlowPane },
          { name: "Timeline", size: 20, min: "90px", content: () => <TimelinePane /> },
        ]}
      />
    ),
  };
  const right: SplitPart = { name: "Step", size: 28, min: "300px", content: RightPanes };

  function FlowPane() {
    const says = () => {
      if (watching.following() && watching.canFollow()) return "Following";
      const { status, from } = view().run;
      if (from && watching.canFollow()) return `Going On from ${passOf(from)}`;
      return watching.canFollow() ? "As It Runs" : RUN_STATUS[status].word;
    };
    return (
      <Pane title="Flow" about={says()} active>
        <WhyItFailed view={view()} />
        <LeftOut all={watching.document()?.left_out ?? []} />
        <Show
          when={outline()}
          fallback={
            <p class="muted">The document of this run isn’t there any more. The timeline and the story tell what it did.</p>
          }
        >
          {(outline) => (
            <Drawing
              outline={outline()}
              overlay={overlay()!}
              selected={watching.selected()?.step ?? null}
              onSelect={(id: StepId) => watching.select(id)}
              label={`What the run ${view().run.name} does`}
              onControls={studio.setDrawing}
            />
          )}
        </Show>
      </Pane>
    );
  }

  function About() {
    return (
      <>
        <Show when={decision()}>{(about) => <DecisionPane about={about()} />}</Show>
        <Show when={plans()}>
          {(about) => <PlanPane about={about()} chosen={plan()} onChoose={setPlan} onShowPrompt={() => setAsStep(true)} />}
        </Show>
        <Show when={kind() === "value"}>
          <OwnValuePane />
        </Show>
        <Show when={kind() === "step"}>
          <StepPane onShowPlan={about().kind === "plan" ? () => setAsStep(false) : undefined} />
        </Show>
      </>
    );
  }

  // Whichever question is selected here is the one that is answered.
  createEffect(studio.questionHere, (id) => studio.answering.show(id));

  function RightPanes() {
    // As long as nothing was selected by hand the panes stay where they are, also when the run ends.
    const isWhole = createMemo(() => kind() !== "step" && !watching.following());
    const story = () => <StoryPane onPlan={setPlan} />;
    const others = () => (
      <Show
        when={isWhole()}
        fallback={
          <Split
            id="flow-right"
            orientation="vertical"
            parts={[
              { name: "Step", size: 70, min: "200px", content: About },
              { name: "Story", size: 30, min: "90px", content: story },
            ]}
          />
        }
      >
        <About />
      </Show>
    );
    return (
      <Show when={studio.questionHere()} fallback={others()}>
        {(id) => <QuestionPane id={id()} />}
      </Show>
    );
  }

  return (
    <Show when={studio.narrow()} fallback={<Split id="flow" parts={[document, middle, right]} />}>
      <Split
        id="flow-narrow"
        parts={[
          { ...middle, size: 60 },
          { ...right, size: 40 },
        ]}
      />
      <Drawer open={studio.drawerOpen()} onClose={() => studio.setDrawerOpen(false)} title="Document" class="files-drawer">
        <RunOutline overlay={overlay()} />
      </Drawer>
    </Show>
  );
}
