import { createMemo, createSignal, For, Show } from "solid-js";
import type { Step } from "../core/core";
import type { StepId } from "../drawing/overlay";
import { Pane } from "../frame/Pane";
import { Tree, TreeGroup, TreeItem, TreeItemLabel } from "../kit/tree";
import { useStudio } from "../studio";
import { allSteps, nameOf } from "./steps";

const SIGNS: Record<string, string> = { if: "◆", conditional: "◆", loop: "⟳", reflector: "⟳" };

/** The document's steps, a row for each. */
export function OutlinePane() {
  const studio = useStudio();
  const { writing } = studio;
  const [folded, setFolded] = createSignal<StepId[]>([]);
  const steps = createMemo(() => writing.inspection()?.outline.steps ?? []);
  const branches = createMemo(() => allSteps(steps()).flatMap(({ step }) => (step.steps.length > 0 ? [step.document_path] : [])));
  // By its place in the document, so that a row stays while its step is written.
  const rows = (steps: () => Step[], level: number) => (
    <For each={steps()} keyed={(step) => step.document_path}>
      {(step) => (
        <TreeItem class="tree-branch" value={step().document_path} branch={step().steps.length > 0}>
          <div class="tree-row" style={{ "--level": level }}>
            <span class={["tree-sign", { steers: SIGNS[step().kind] === "◆" }]}>
              {folded().includes(step().document_path) ? "▸" : (SIGNS[step().kind] ?? "·")}
            </span>
            <TreeItemLabel class="tree-name">{nameOf(step())}</TreeItemLabel>
            <span class="tree-aside">{step().kind}</span>
          </div>
          <Show when={step().steps.length > 0}>
            <TreeGroup>{rows(() => step().steps, level + 1)}</TreeGroup>
          </Show>
        </TreeItem>
      )}
    </For>
  );
  return (
    <Pane
      title="Document"
      about={writing.documentPath() === writing.active() ? undefined : (writing.documentPath() ?? undefined)}
    >
      <Show when={steps().length > 0} fallback={<p class="tree-more muted">It has no steps yet.</p>}>
        <Tree
          class="tree"
          aria-label="Steps"
          activation="automatic"
          expandOnPress={false}
          value={writing.selected()}
          onValueChange={(id) => id !== null && writing.select(id)}
          expanded={branches().filter((id) => !folded().includes(id))}
          onExpandedChange={(open) => setFolded(branches().filter((id) => !open.includes(id)))}
          onAction={(id, { event }) => {
            // Enter goes on to the text. A click only selects.
            if (!(event instanceof KeyboardEvent)) return;
            studio.setDrawerOpen(false);
            void writing.enter(id);
          }}
        >
          {rows(steps, 0)}
        </Tree>
      </Show>
    </Pane>
  );
}
