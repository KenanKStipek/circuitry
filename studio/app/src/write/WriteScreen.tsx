import { Show } from "solid-js";
import { Drawing } from "../drawing/Drawing";
import { Pane } from "../frame/Pane";
import { Split } from "../frame/Split";
import { useStudio } from "../studio";
import { FilesPane } from "./FilesPane";
import { OutlinePane } from "./OutlinePane";
import { StepPane } from "./StepPane";
import { TextPane } from "./TextPane";

/** A document as text, as an outline and as a drawing. A step is selected in all three. */
export function WriteScreen() {
  return (
    <Split
      id="write"
      parts={[
        { name: "Files", size: 15, min: "190px", content: LeftPanes },
        { name: "Text", size: 38, min: "300px", content: () => <TextPane /> },
        { name: "Flow", size: 47, min: "300px", content: RightPanes },
      ]}
    />
  );
}

const LeftPanes = () => (
  <Split
    id="write-left"
    orientation="vertical"
    parts={[
      { name: "Files", size: 36, min: "110px", content: () => <FilesPane /> },
      { name: "Document", size: 64, min: "110px", content: () => <OutlinePane /> },
    ]}
  />
);

const RightPanes = () => (
  <Split
    id="write-right"
    orientation="vertical"
    parts={[
      { name: "Flow", size: 72, min: "160px", content: () => <FlowPane /> },
      { name: "Step", size: 28, min: "110px", content: () => <StepPane /> },
    ]}
  />
);

/** The drawing of the text as it is now, also while it has mistakes. */
function FlowPane() {
  const studio = useStudio();
  const { writing } = studio;
  return (
    <Pane title="Flow" about="As Written">
      <Show when={writing.inspection()} fallback={<p class="muted">No document is open.</p>}>
        {(inspection) => (
          <Drawing
            outline={inspection().outline}
            selected={writing.selected()}
            onSelect={writing.select}
            onEnter={() => writing.focusText()}
            label={`The drawing of ${writing.documentPath()}`}
            onControls={studio.setDrawing}
          />
        )}
      </Show>
    </Pane>
  );
}
