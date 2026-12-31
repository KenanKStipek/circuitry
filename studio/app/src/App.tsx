import type { JSX } from "@solidjs/web";
import { createEffect, For, onSettled, Show } from "solid-js";
import { canRun, COMMANDS, hereFor, isAvailable, menuCommands, runCommand } from "./commands/commands";
import { CommandPalette } from "./commands/CommandPalette";
import { HelpSheet } from "./commands/HelpSheet";
import { isFunctionKey, isTyping, matchesKeys, pressOfKeys } from "./commands/keys";
import type { Core } from "./core/core";
import { ElectricityDialogs, ElectricityLine } from "./electricity/ElectricityLine";
import { FlowScreen } from "./flow/FlowScreen";
import { KeyLine } from "./frame/KeyLine";
import { TopBar } from "./frame/TopBar";
import { createPressSwitch } from "./kit/press";
import { Tabs, TabsPanel } from "./kit/tabs";
import { toast, Toasts } from "./kit/toast";
import { ForgetRunDialog } from "./questions/ForgetRunDialog";
import { LeaveRunsDialog } from "./runs/LeaveRunsDialog";
import { RunDialog } from "./runs/RunDialog";
import { RunsScreen } from "./runs/RunsScreen";
import { RunTotals } from "./runs/RunTotals";
import { EmptyScreen } from "./screens/EmptyScreen";
import { SettingsScreen } from "./screens/SettingsScreen";
import { StoreScreen } from "./store/StoreScreen";
import { TABS, useStudio, type Tab } from "./studio";
import { ThemeDialog } from "./themes/ThemeDialog";
import { TryDialogs } from "./trying/TryDialogs";
import { TryScreen } from "./trying/TryScreen";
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
    if (ignored) return;
    const command = COMMANDS.find((command) => command.id === id);
    if (from === "menu" && command?.keys?.startsWith("mod+") && studio.asks() && !canRun(command, studio)) {
      // The menu takes its keys before the page hears them, but the window that is open can have the same ones.
      const press = pressOfKeys(command.keys, studio.info.platform);
      (document.activeElement ?? document.body).dispatchEvent(press);
    } else runCommand(id, studio);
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

  /** A tree goes to the row that begins with a letter, but a command that has this key now goes first. */
  const onKeyInTree = (event: KeyboardEvent) => {
    if (event.key.length > 1 || !(event.target as Element).closest?.("[role=tree]")) return;
    onKeyDown(event);
    if (event.defaultPrevented) event.stopPropagation();
  };

  /** The document in the Write screen, while that is shown. */
  const shownDocument = () => (studio.screen() === "write" ? studio.writing.documentPath() : null);
  const press = createPressSwitch();
  /** The news of the runs are heard, so they can be asked for. */
  let isReady = false;
  onSettled(() => {
    document.addEventListener("keydown", onKeyDown);
    document.addEventListener("keydown", onKeyInTree, true);
    const width = matchMedia(NARROW);
    const onWidth = () => {
      studio.setNarrow(width.matches);
      studio.setDrawerOpen(false);
    };
    onWidth();
    width.addEventListener("change", onWidth);
    props.core
      .setMenu(menuCommands(), (id) => run(hereFor(id, studio), "menu"))
      .then(() => props.core.onLeave((runs, tries) => studio.leaveWindow(runs, tries)))
      .then(() => studio.watching.begin())
      .then(() => {
        isReady = true;
        studio.watching.showList(studio.screen() === "runs");
      })
      .then(() => studio.openLastFolder())
      .then(() => props.core.pageReady())
      .then(() => {
        void studio.models.look();
        return studio.electricity.look();
      })
      .catch((error: unknown) => toast.error(String(error)));
    // Another program can change a file while this window has the focus, but mostly it did before.
    const lookAtLastRun = () => {
      const shown = shownDocument();
      if (shown !== null) studio.watching.lookAtLastRun(shown);
    };
    const look = () => {
      // One changes a theme's file with this window beside the editor.
      if (!document.hidden) void studio.own.look();
      void studio.electricity.lookAgain();
      if (!document.hasFocus()) return;
      void studio.writing.look();
      if (studio.watching.lastRun()?.is_going) lookAtLastRun();
    };
    const looking = setInterval(look, LOOK_EVERY_MS);
    window.addEventListener("focus", look);
    // A run can have been started in a terminal.
    window.addEventListener("focus", lookAtLastRun);
    return () => {
      window.removeEventListener("focus", lookAtLastRun);
      clearInterval(looking);
      window.removeEventListener("focus", look);
      press.set(false);
      document.removeEventListener("keydown", onKeyDown);
      document.removeEventListener("keydown", onKeyInTree, true);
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
    () => studio.screen(),
    (screen) => {
      if (isReady) studio.watching.showList(screen === "runs");
      if (screen === "runs") studio.lookAtRecentDocuments();
      studio.watching.showStore(screen === "store");
    },
  );

  createEffect(
    () => [shownDocument(), studio.watching.canFollow()] as const,
    ([document]) => {
      if (document !== null) studio.watching.lookAtLastRun(document);
    },
  );

  createEffect(
    () => studio.isDialogOpen(),
    (open) => void studio.electricity.setFree(!open),
  );

  createEffect(
    () => studio.settings().press_on_mouse_down,
    (on) => press.set(on),
  );

  /** What a try is, in the line below it. */
  const TryLine = () => {
    const question = () => studio.trying.step()?.as_it_ran.question;
    return (
      <span class="muted">
        only this step runs{question() ? ", and the question after it" : ""}. The rest of the document waits.
      </span>
    );
  };

  const screenOf = (tab: Tab): (() => JSX.Element) | null | undefined => {
    if (tab === "runs") return RunsScreen;
    if (tab === "flow") return FlowScreen;
    if (tab === "store") return StoreScreen;
    return tab === "write" ? (props.write ?? (studio.folder() && WriteScreen)) : null;
  };

  return (
    <Tabs
      class="window"
      value={studio.screen() === "settings" || studio.screen() === "try" ? null : studio.screen()}
      onValueChange={(tab) => tab && studio.show(tab as Tab)}
    >
      <TopBar />
      <main class="screen">
        <For each={TABS}>
          {(tab) => (
            <TabsPanel class="tab-panel" value={tab}>
              <Show when={screenOf(tab)} fallback={<EmptyScreen tab={tab} />}>
                {(content) => content()()}
              </Show>
            </TabsPanel>
          )}
        </For>
        <Show when={studio.screen() === "settings"}>
          <SettingsScreen />
        </Show>
        <Show when={studio.screen() === "try" && studio.trying.step()} keyed>
          <TryScreen />
        </Show>
      </main>
      <p class="totals">
        <Show
          when={studio.screen() === "settings"}
          fallback={
            <Show when={studio.screen() !== "try"} fallback={<TryLine />}>
              <Show when={studio.screen() === "write" && studio.writing.active()} fallback={<RunTotals />}>
                {(path) => (
                  <span class="muted">
                    {studio.folder()?.path}/{path()}
                  </span>
                )}
              </Show>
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
      <LeaveRunsDialog />
      <ForgetRunDialog />
      <RunDialog />
      <TryDialogs />
      <ElectricityDialogs />
      <p class="sr-only" role="status" aria-label="What the Run Does">
        {studio.watching.told()}
      </p>
      <p class="sr-only" role="status" aria-label="What a Try Does">
        {studio.trying.told()}
      </p>
      <ThemeDialog />
      <Toasts />
    </Tabs>
  );
}
