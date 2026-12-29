import { For, Show } from "solid-js";
import { Button } from "../kit/button";
import { clockText } from "../runs/clock";
import { isGoing } from "../runs/on-document";
import { TabsList, TabsTab } from "../kit/tabs";
import { MainButton } from "../runs/MainButton";
import { QuestionsButton, RunCounts, RunState } from "../runs/RunState";
import { SCREEN_NAMES, TABS, useStudio } from "../studio";

/**
 * The first line: name, screen, what is open, and the tabs. The window can be dragged by it. On
 * macOS the system draws the window's buttons over its left end.
 */
export function TopBar() {
  const studio = useStudio();
  const { watching, writing } = studio;
  /** The file that is open, on the screen where it is. */
  const document = () => (studio.screen() === "write" ? writing.active() : null);
  const run = () => (studio.screen() === "flow" || studio.screen() === "store" ? watching.run()?.run : undefined);
  /** `review, as in pebbly-larch, pass 2` */
  const tried = () => {
    const step = studio.trying.step();
    if (!step) return null;
    const pass = step.names.slice(0, -1).findLast((name) => name.startsWith("pass "));
    return [step.names.at(-1), `as in ${step.run_name}`, pass].filter(Boolean).join(", ");
  };
  const about = () => {
    if (run()) return run()!.name;
    if (studio.screen() === "runs" && watching.list()?.lines.length) return null;
    if (studio.screen() === "settings") return studio.drawerTitle() ? null : "Model and Themes";
    if (studio.screen() === "try") return tried();
    if (!document()) return studio.folder()?.path;
    const edited = writing.open().some(({ path, edited }) => edited && path === document());
    return [writing.folder()?.branch, edited ? "edited" : null].filter(Boolean).join(", ");
  };
  /** The time now while something runs, and else when the run ended. */
  const clock = () => {
    const head = run();
    const goes = head ? isGoing(head.status) : watching.list()?.lines.some(({ group }) => group === "running");
    if (goes && (head || studio.screen() === "runs")) return clockText(watching.clock());
    return head?.ended ? clockText(Date.parse(head.ended)) : null;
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
      <h1>
        {document() ??
          run()?.document ??
          (studio.screen() === "try" ? studio.trying.step()?.document : null) ??
          SCREEN_NAMES[studio.screen()]}
      </h1>
      <Show when={studio.screen() === "try"}>
        <span class="faint">·</span>
        <b class="top-view">{SCREEN_NAMES.try}</b>
      </Show>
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
      <Show when={run()}>{(run) => <RunState run={run()} />}</Show>
      <Show when={studio.screen() === "runs"}>
        <RunCounts />
      </Show>
      <QuestionsButton />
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
      <MainButton />
      <Show when={clock()}>{(clock) => <span class="clock">{clock()}</span>}</Show>
    </header>
  );
}
