import { yaml } from "@codemirror/lang-yaml";
import { MergeView } from "@codemirror/merge";
import { EditorState } from "@codemirror/state";
import { EditorView, lineNumbers } from "@codemirror/view";
import { onSettled } from "solid-js";
import { Button } from "../kit/button";
import { Dialog } from "../kit/dialog";
import { useStudio } from "../studio";
import { nonce } from "./editor";
import { painting } from "./paint";

/** What is on the disk and what is in the editor, side by side. */
export function Difference() {
  const studio = useStudio();
  const close = () => studio.setDifferenceOpen(false);
  const isOpen = () => studio.differenceOpen() && studio.writing.conflict()?.disk === "changed";
  return (
    <Dialog open={isOpen()} onClose={close} title={`The Difference in ${studio.writing.active() ?? ""}`} class="difference">
      <div class="difference-names">
        <h3 class="sub">On the Disk</h3>
        <h3 class="sub">Yours</h3>
      </div>
      <BothTexts />
      <div class="pane-actions">
        <Button
          class="btn"
          data-press="off"
          onClick={() => {
            close();
            studio.writing.reload();
          }}
        >
          Reload
        </Button>
        <Button
          class="btn btn-outline"
          data-press="off"
          onClick={() => {
            close();
            void studio.writing.keepMine();
          }}
        >
          Keep Mine
        </Button>
        <Button class="btn btn-ghost" onClick={close}>
          Not Now
        </Button>
      </div>
    </Dialog>
  );
}

function BothTexts() {
  const { writing } = useStudio();
  let place!: HTMLDivElement;
  onSettled(() => {
    const texts = writing.difference();
    if (!texts) return;
    const extensions = [
      EditorView.cspNonce.of(nonce()),
      EditorState.readOnly.of(true),
      lineNumbers(),
      ...(/\.ya?ml$/i.test(writing.active() ?? "") ? [yaml(), painting(true)] : [painting(false)]),
    ];
    const both = new MergeView({
      parent: place,
      a: { doc: texts.disk, extensions: [...extensions, EditorView.contentAttributes.of({ "aria-label": "On the disk" })] },
      b: { doc: texts.mine, extensions: [...extensions, EditorView.contentAttributes.of({ "aria-label": "Yours" })] },
      collapseUnchanged: { margin: 3, minSize: 6 },
      gutter: false,
    });
    return () => both.destroy();
  });
  return <div ref={(element) => (place = element)} class="difference-texts" />;
}
