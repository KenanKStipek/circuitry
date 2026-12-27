import { For, Show } from "solid-js";
import { Button } from "../kit/button";
import { TabsList, TabsTab } from "../kit/tabs";
import { SCREEN_NAMES, TABS, useStudio } from "../studio";

/**
 * The first line: name, screen, what is open, and the tabs. The window can be dragged by it. On
 * macOS the system draws the window's buttons over its left end.
 */
export function TopBar() {
  const studio = useStudio();
  const { writing } = studio;
  /** The file that is open, on the screen where it is. */
  const document = () => (studio.screen() === "write" ? writing.active() : null);
  const about = () => {
    if (studio.screen() === "settings") return "Theme";
    if (!document()) return studio.folder()?.path;
    const edited = writing.open().some(({ path, edited }) => edited && path === document());
    return [writing.folder()?.branch, edited ? "edited" : null].filter(Boolean).join(", ");
  };
  const problems = () => {
    const { errors, warnings } = writing.counts();
    const said = (sign: string, count: number, word: string) => `${sign} ${count} ${word}${count === 1 ? "" : "s"}`;
    if (errors > 0) return said("✗", errors, "Problem");
    return warnings > 0 ? said("▲", warnings, "Warning") : null;
  };
  return (
    <header class={["top", { "with-window-buttons": studio.info.platform === "macos" }]} data-tauri-drag-region="deep">
      <span class="name">studio</span>
      <h1>{document() ?? SCREEN_NAMES[studio.screen()]}</h1>
      <Show when={about()}>
        {(about) => (
          <>
            <span class="faint">·</span>
            <span class="muted about">{about()}</span>
          </>
        )}
      </Show>
      <Show when={document() && problems()}>
        {(problems) => (
          <>
            <span class="faint">·</span>
            <Button
              class={["problems", { warnings: problems().startsWith("▲") }]}
              title="Go to the next one"
              onClick={() => studio.writing.nextProblem()}
            >
              {problems()}
            </Button>
          </>
        )}
      </Show>
      <Show when={studio.drawerTitle()}>
        {(title) => (
          <Button class="btn btn-outline btn-sm" onClick={() => studio.setDrawerOpen(true)}>
            {title()}
          </Button>
        )}
      </Show>
      <span class="grow" />
      <TabsList class="screen-tabs" aria-label="Screens">
        <For each={TABS}>
          {(tab, index) => (
            <TabsTab class="screen-tab" value={tab} aria-keyshortcuts={String(index())}>
              <kbd aria-hidden="true">{index()}</kbd>
              {SCREEN_NAMES[tab]}
            </TabsTab>
          )}
        </For>
      </TabsList>
    </header>
  );
}
