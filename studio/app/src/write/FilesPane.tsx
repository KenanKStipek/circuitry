import { createMemo, createSignal, For, Show } from "solid-js";
import { Pane } from "../frame/Pane";
import { Button } from "../kit/button";
import { Tree, TreeGroup, TreeItem, TreeItemIndicator, TreeItemLabel } from "../kit/tree";
import { useStudio } from "../studio";

type Entry = { path: string; name: string; files: Entry[] };

/** The files in their folders. */
export function filesTree(paths: string[]): Entry[] {
  const top: Entry = { path: "", name: "", files: [] };
  for (const path of paths) {
    let folder = top;
    const parts = path.split("/");
    for (const [index, name] of parts.entries()) {
      const here = parts.slice(0, index + 1).join("/");
      let entry = folder.files.find((other) => other.path === here);
      if (!entry) folder.files.push((entry = { path: here, name, files: [] }));
      folder = entry;
    }
  }
  return top.files;
}

const FOLDER = "";

/** The documents, prompt files and tests of the folder. */
export function FilesPane() {
  const studio = useStudio();
  const { writing } = studio;
  const [expanded, setExpanded] = createSignal<string[]>([FOLDER]);
  const files = createMemo(() => filesTree(writing.folder()?.files.map(({ path }) => path) ?? []));
  const isEdited = (path: string) => writing.open().some((file) => file.path === path && file.edited);

  const row = (entry: Entry, level: number) => (
    <Show
      when={entry.files.length > 0}
      fallback={
        <TreeItem class="tree-row" value={entry.path} style={{ "--level": level }}>
          <span class="tree-sign">·</span>
          <TreeItemLabel class="tree-name">{entry.name}</TreeItemLabel>
          <Show when={isEdited(entry.path)}>
            <span class="tree-aside" role="img" aria-label="edited" title="Edited, not saved yet">
              ✎
            </span>
          </Show>
        </TreeItem>
      }
    >
      <TreeItem class="tree-branch" value={entry.path} branch>
        <div class="tree-row" style={{ "--level": level }}>
          <TreeItemIndicator class="tree-sign tree-arrow" />
          <TreeItemLabel class="tree-name">{entry.name}</TreeItemLabel>
        </div>
        <TreeGroup>
          <For each={entry.files}>{(inside) => row(inside, level + 1)}</For>
        </TreeGroup>
      </TreeItem>
    </Show>
  );

  return (
    <Pane title="Files">
      <Tree
        class="tree"
        aria-label="Files"
        value={writing.active()}
        expanded={expanded()}
        onExpandedChange={setExpanded}
        onAction={(path) => {
          if (!writing.folder()?.files.some((file) => file.path === path)) return;
          studio.setDrawerOpen(false);
          return writing.openFile(path);
        }}
      >
        <TreeItem class="tree-branch" value={FOLDER} branch>
          <div class="tree-row">
            <TreeItemIndicator class="tree-sign tree-arrow" />
            <TreeItemLabel class="tree-name">{writing.folder()?.name}</TreeItemLabel>
          </div>
          <TreeGroup>
            <For each={files()}>{(entry) => row(entry, 1)}</For>
          </TreeGroup>
        </TreeItem>
      </Tree>
      <Show when={writing.folder()?.cut}>
        <p class="tree-more muted">There are more files than are shown.</p>
      </Show>
      <Show when={files().length === 0}>
        <p class="tree-more muted">There is no document in this folder yet.</p>
      </Show>
      <div class="pane-actions">
        <Button class="btn btn-outline btn-sm" onClick={() => studio.setNewDocumentOpen(true)}>
          New Document…
        </Button>
      </div>
    </Pane>
  );
}
