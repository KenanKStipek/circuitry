import { For, onSettled, Show } from "solid-js";
import { Pane } from "../frame/Pane";
import { Button } from "../kit/button";
import { useStudio } from "../studio";

const nameOf = (path: string) => path.split("/").at(-1);

/** The editor, with a tab for each file when more than one is open. */
export function TextPane() {
  const studio = useStudio();
  const { writing } = studio;
  let place!: HTMLDivElement;
  onSettled(() => writing.attach(place));
  return (
    <Pane title="Text" about={writing.active() ?? undefined}>
      <Show when={writing.open().length > 1}>
        <div class="file-tabs" role="group" aria-label="Open files">
          <For each={writing.open()} keyed={(file) => file.path}>
            {(file) => (
              <span class={["file-tab", { shown: file().path === writing.active() }]}>
                <Button
                  class="file-tab-name"
                  title={file().path}
                  aria-current={file().path === writing.active() ? "true" : undefined}
                  onClick={() => writing.openFile(file().path)}
                >
                  {nameOf(file().path)}
                  <Show when={file().edited}>
                    <span role="img" aria-label="edited">
                      {" "}
                      ✎
                    </span>
                  </Show>
                </Button>
                <Button class="file-tab-close" aria-label={`Close ${file().path}`} onClick={() => studio.closeFile(file().path)}>
                  ×
                </Button>
              </span>
            )}
          </For>
        </div>
      </Show>
      <Show when={writing.conflict()}>
        {(file) => (
          <div class="disk-bar" role="alert">
            <p>
              <b>{file().path}</b> {file().disk === "gone" ? "isn’t on the disk any more." : "was changed by another program."}
            </p>
            <Show
              when={file().disk === "changed"}
              fallback={
                <Button class="btn btn-sm" data-press="off" onClick={() => studio.closeFile(file().path)}>
                  Close
                </Button>
              }
            >
              <Button class="btn btn-sm" data-press="off" onClick={() => writing.reload()}>
                Reload
              </Button>
            </Show>
            <Button class="btn btn-sm btn-outline" data-press="off" onClick={() => writing.keepMine()}>
              Keep Mine
            </Button>
            <Show when={file().disk === "changed"}>
              <Button class="btn btn-sm btn-outline" onClick={() => studio.setDifferenceOpen(true)}>
                Show the Difference
              </Button>
            </Show>
          </div>
        )}
      </Show>
      <div ref={(element) => (place = element)} class={["text-editor", { empty: writing.active() === null }]} />
      <Show when={writing.active() === null}>
        <p class="muted text-empty">No file is open.</p>
      </Show>
    </Pane>
  );
}
