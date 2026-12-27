import type { JSX } from "@solidjs/web";
import { createEffect, For, onSettled, Show } from "solid-js";
import { canRun, COMMANDS, isAvailable, menuCommands, runCommand } from "./commands/commands";
import { CommandPalette } from "./commands/CommandPalette";
import { HelpSheet } from "./commands/HelpSheet";
import { isFunctionKey, isTyping, matchesKeys } from "./commands/keys";
import type { Core } from "./core/core";
import { ElectricityDialogs, ElectricityLine } from "./electricity/ElectricityLine";
import { KeyLine } from "./frame/KeyLine";
import { TopBar } from "./frame/TopBar";
import { createPressSwitch } from "./kit/press";
import { Tabs, TabsPanel } from "./kit/tabs";
import { toast, Toasts } from "./kit/toast";
import { EmptyScreen } from "./screens/EmptyScreen";
import { SettingsScreen } from "./screens/SettingsScreen";
import { TABS, useStudio, type Tab } from "./studio";
import { ThemeDialog } from "./themes/ThemeDialog";
import { applyTheme } from "./themes/theme-vars";
import { Difference } from "./write/Difference";
import { LeaveDialog } from "./write/LeaveDialog";
import { NewDocument } from "./write/NewDocument";
import { WriteScreen } from "./write/WriteScreen";
import { LOOK_EVERY_MS } from "./write/writing";

/** Below this width the left pane is a drawer. */
const NARROW = "(width < 1280px)";
/** The native menu and the page can both hear the same key press. It counts once. */
const SAME_PRESS_MS = 300;

export type AppProps = {
  core: Core;
  /** What the Write screen shows instead of nothing: the drawing's own page in the stand-in. */
  write?: () => JSX.Element;
};

export function App(props: AppProps) {
  const studio = useStudio();

  let last = { id: "", from: "", at: 0 };
  const run = (id: string, from: "keys" | "menu", ignored = false) => {
    const again = last.id === id && last.from !== from && performance.now() - last.at < SAME_PRESS_MS;
    if (again) return;
    last = { id, from, at: performance.now() };
    if (!ignored) runCommand(id, studio);
  };

  const onKeyDown = (event: KeyboardEvent) => {
    const command = COMMANDS.find(
      ({ keys, run, ...rest }) =>
        run && keys && isAvailable({ ...rest }, studio) && matchesKeys(event, keys, studio.info.platform),
    );
    if (!command?.keys) return;
    if (!command.keys.startsWith("mod+")) {
      // A dialog, a drawer and a text field have plain keys of their own.
      const theirs = !canRun(command, studio) || (studio.drawerOpen() && command.keys === "escape");
      if (event.defaultPrevented || theirs || (isTyping(event.target) && !isFunctionKey(command.keys))) return;
    }
    // The native menu can have the same shortcut, so one that is ignored here is still counted.
    const ignored = event.defaultPrevented || event.repeat;
    event.preventDefault();
    run(command.id, "keys", ignored);
  };

  const press = createPressSwitch();
  onSettled(() => {
    document.addEventListener("keydown", onKeyDown);
    const width = matchMedia(NARROW);
    const onWidth = () => {
      studio.setNarrow(width.matches);
      studio.setDrawerOpen(false);
    };
    onWidth();
    width.addEventListener("change", onWidth);
    props.core
      .setMenu(menuCommands(), (id) => run(id, "menu"))
      .then(() => props.core.onLeave(() => studio.leaveWindow()))
      .then(() => studio.openLastFolder())
      .then(() => props.core.pageReady())
      .then(() => studio.electricity.look())
      .catch((error: unknown) => toast.error(String(error)));
    // Another program can change a file while this window has the focus, but mostly it did before.
    const look = () => {
      if (document.hasFocus()) void studio.writing.look();
      // One changes a theme's file with this window beside the editor.
      if (!document.hidden) void studio.own.look();
    };
    const looking = setInterval(look, LOOK_EVERY_MS);
    window.addEventListener("focus", look);
    return () => {
      clearInterval(looking);
      window.removeEventListener("focus", look);
      press.set(false);
      document.removeEventListener("keydown", onKeyDown);
      width.removeEventListener("change", onWidth);
    };
  });

  createEffect(
    () => studio.shownTheme(),
    (theme) => applyTheme(theme),
  );

  createEffect(
    () => studio.writing.unsaved().length > 0 || studio.own.edited() !== null,
    (unsaved) => void props.core.setUnsaved(unsaved),
  );

  createEffect(
    () => studio.settings().press_on_mouse_down,
    (on) => press.set(on),
  );

  return (
    <Tabs
      class="window"
      value={studio.screen() === "settings" ? null : studio.screen()}
      onValueChange={(tab) => tab && studio.show(tab as Tab)}
    >
      <TopBar />
      <main class="screen">
        <For each={TABS}>
          {(tab) => (
            <TabsPanel class="tab-panel" value={tab}>
              <Show
                when={tab === "write" && (props.write ?? (studio.folder() && WriteScreen))}
                fallback={<EmptyScreen tab={tab} />}
              >
                {(write) => write()()}
              </Show>
            </TabsPanel>
          )}
        </For>
        <Show when={studio.screen() === "settings"}>
          <SettingsScreen />
        </Show>
      </main>
      <p class="totals">
        <Show
          when={studio.screen() === "settings"}
          fallback={
            <Show
              when={studio.screen() === "write" && studio.writing.active()}
              fallback={
                <>
                  <b>Totals</b> <span class="muted">no run yet</span>
                </>
              }
            >
              {(path) => (
                <span class="muted">
                  {studio.folder()?.path}/{path()}
                </span>
              )}
            </Show>
          }
        >
          <Show
            when={studio.settings().follow_system}
            fallback={
              <>
                <span class="muted">Your own themes are files in</span> {studio.own.all().folder}
                <span class="muted">, and osi reads the same ones.</span>
              </>
            }
          >
            <span class="muted">The system is</span> {studio.systemDark() ? "dark" : "light"}
            <span class="muted"> now. Choose a dark theme and a light one.</span>
          </Show>
        </Show>
        <ElectricityLine />
      </p>
      <KeyLine />
      <CommandPalette />
      <HelpSheet />
      <NewDocument />
      <Difference />
      <LeaveDialog />
      <ElectricityDialogs />
      <ThemeDialog />
      <Toasts />
    </Tabs>
  );
}
