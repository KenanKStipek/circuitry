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
  return (
    <header class={["top", { "with-window-buttons": studio.info.platform === "macos" }]} data-tauri-drag-region="deep">
      <span class="name">studio</span>
      <h1>{SCREEN_NAMES[studio.screen()]}</h1>
      <Show when={studio.screen() === "settings" ? "Theme" : studio.folder()?.path}>
        {(about) => (
          <>
            <span class="faint">·</span>
            <span class="muted about">{about()}</span>
          </>
        )}
      </Show>
      <Show when={studio.screen() === "settings" && studio.narrow()}>
        <Button class="btn btn-outline btn-sm" onClick={() => studio.setDrawerOpen(true)}>
          Themes
        </Button>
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
