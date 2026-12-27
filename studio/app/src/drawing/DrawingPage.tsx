import { createSignal } from "solid-js";
import { recordedDocuments } from "../core/stand-in-core";
import { Pane } from "../frame/Pane";
import { useStudio } from "../studio";
import { Drawing } from "./Drawing";
import { EXAMPLE_RUNS, type Moment } from "./example-runs";
import type { StepId } from "./overlay";

/**
 * A recorded document in the drawing, for `pnpm dev` and the browser tests:
 * `?drawing=learn/loop`, or `?drawing=issue&run=review` with a run on it.
 */
export async function drawingPage(address: URLSearchParams) {
  const name = address.get("drawing");
  const document = (await recordedDocuments()).find((document) => document.name === name);
  if (!document) throw new Error(`There is no recorded document ${name}`);
  const overlay = EXAMPLE_RUNS[address.get("run") as Moment];
  return function DrawingPage() {
    const studio = useStudio();
    const [selected, setSelected] = createSignal<StepId | null>(address.get("step"));
    return (
      <Pane title="Flow" about={overlay ? "A Run" : "As Written"} active>
        <Drawing
          outline={document.inspection.outline}
          overlay={overlay}
          selected={selected()}
          onSelect={setSelected}
          label={`The drawing of ${document.name}`}
          onControls={studio.setDrawing}
        />
      </Pane>
    );
  };
}
