import { createEffect, createMemo, createSignal, For, onSettled, Show, type Accessor } from "solid-js";
import type { Theme } from "../core/core";
import { Pane } from "../frame/Pane";
import { Split, type SplitPart } from "../frame/Split";
import { Button } from "../kit/button";
import { Drawer } from "../kit/drawer";
import { Switch } from "../kit/switch";
import { OwnModel } from "../models/OwnModel";
import { useStudio } from "../studio";
import { ColorsPane } from "../themes/ColorsPane";
import { themeVars } from "../themes/theme-vars";
import { FlowPreview } from "./FlowPreview";

const SWATCHES = ["accent_primary", "accent_secondary", "status_done", "warning", "error", "status_info"] as const;

/** The Studio's own model, the themes with a preview, and how the mouse works. */
export function SettingsScreen() {
  const studio = useStudio();
  const themes: SplitPart = { name: "Themes", size: 33, min: "360px", content: () => <Left /> };
  const colors: SplitPart = { name: "Colors", size: 22, min: "270px", content: () => <ColorsPane /> };
  const preview: SplitPart = { name: "Preview", size: 45, min: "360px", content: () => <Preview /> };
  return (
    <Show when={studio.narrow()} fallback={<Split id="settings" parts={[themes, colors, preview]} />}>
      <Split
        id="settings-narrow"
        parts={[
          { ...colors, size: 36 },
          { ...preview, size: 64 },
        ]}
      />
      <Drawer
        open={studio.drawerOpen()}
        onClose={() => studio.setDrawerOpen(false)}
        title="Model and Themes"
        initialFocus={() => document.querySelector<HTMLElement>(".theme-list")}
      >
        <Left />
      </Drawer>
    </Show>
  );
}

/** What the Studio's runs have, and below it the themes. */
function Left() {
  return (
    <div class="settings-left">
      <OwnModel />
      <Themes />
    </div>
  );
}

const COLUMNS = 2;
const STEPS: Record<string, number> = { ArrowUp: -COLUMNS, ArrowDown: COLUMNS, ArrowLeft: -1, ArrowRight: 1 };

const idOf = (theme: Theme) => `theme-${encodeURIComponent(theme.name)}`;

/** The list of themes: the arrow keys show one in the whole window, Enter or a press uses it. */
function Themes() {
  const studio = useStudio();
  const [list, setList] = createSignal<HTMLElement>();
  onSettled(() => list()?.focus({ preventScroll: true }));

  const shown = () => studio.shownTheme();
  const shownId = createMemo(() => idOf(shown()));
  createEffect(
    () => shownId(),
    (id) => document.getElementById(id)?.scrollIntoView({ block: "nearest" }),
  );
  const builtin = () => studio.themes().filter((theme) => !theme.own);
  const own = () => studio.themes().filter((theme) => theme.own);
  const problems = () => studio.own.all().problems;
  const onKeyDown = (event: KeyboardEvent) => {
    if (event.metaKey || event.ctrlKey || event.altKey) return;
    if (event.key === "Enter" || event.key === " ") {
      event.preventDefault();
      studio.useTheme(shown());
      return;
    }
    const step = STEPS[event.key];
    if (step === undefined) return;
    event.preventDefault();
    const themes = studio.themes();
    const next = themes[themes.findIndex(({ name }) => name === shown().name) + step];
    if (!next) return;
    studio.preview(next);
  };

  /** What a theme is used for now: always, or for the system's light or dark. */
  const use = (theme: Theme) => {
    const settings = studio.settings();
    if (!settings.follow_system) return theme.name === settings.theme ? "✓" : "";
    if (theme.name === settings.light_theme) return "✓ Light";
    return theme.name === settings.dark_theme ? "✓ Dark" : "";
  };

  const card = (theme: Accessor<Theme>) => (
    <div
      id={idOf(theme())}
      class={["theme-card", { shown: theme().name === shown().name }]}
      role="option"
      aria-selected={use(theme()) ? "true" : "false"}
      data-press=""
      style={themeVars(theme())}
      onClick={() => studio.useTheme(theme())}
    >
      <div class="theme-title">
        <span title={theme().title}>{theme().title}</span>
        <span>{use(theme())}</span>
      </div>
      <div class="theme-signs" aria-hidden="true">
        <span class="running">● running</span> <span class="done">✓ done</span>
      </div>
      <div class="swatches" aria-hidden="true">
        <For each={SWATCHES}>{(role) => <i style={{ "background-color": theme().colors[role] }} />}</For>
      </div>
    </div>
  );

  return (
    <Pane title="Themes" about="The Same as osi’s">
      <div
        ref={setList}
        class="theme-list"
        role="listbox"
        aria-label="Themes"
        tabindex="0"
        aria-activedescendant={shownId()}
        onKeyDown={onKeyDown}
      >
        <div class="themes" role="group" aria-label="osi’s">
          <For each={builtin()} keyed={(theme) => theme.name}>
            {card}
          </For>
        </div>
        <Show when={own().length > 0}>
          <h3 class="sub" id="own-themes">
            Your Own
          </h3>
          <div class="themes" role="group" aria-labelledby="own-themes">
            <For each={own()} keyed={(theme) => theme.name}>
              {card}
            </For>
          </div>
        </Show>
      </div>
      <Show when={problems().length > 0}>
        <section class="theme-problems" aria-label="Files With a Mistake">
          <h3 class="sub">Files With a Mistake</h3>
          <For each={problems()}>
            {(problem) => (
              <p>
                <span class="problem-sign error">✗</span>
                <code>{problem.place}</code>
                {problem.sentence}
              </p>
            )}
          </For>
        </section>
      </Show>
      <div class="pane-actions staying">
        <Button class="btn btn-primary" onClick={() => studio.makeOwnTheme()}>
          Make Your Own…
        </Button>
        <Button
          class="btn btn-outline"
          aria-pressed={studio.settings().follow_system ? "true" : "false"}
          onClick={() => studio.followSystem(!studio.settings().follow_system)}
        >
          <Show when={studio.settings().follow_system}>✓ </Show>
          Follow the System’s Light and Dark
        </Button>
      </div>
    </Pane>
  );
}

function Preview() {
  return (
    <Split
      id="settings-right"
      orientation="vertical"
      parts={[
        {
          name: "Preview",
          size: 84,
          min: "200px",
          content: () => (
            <Pane title="Preview">
              <FlowPreview />
              <div class="words">
                <p>
                  <b>One change:</b> pass <code>flags=re.ASCII</code> to <code>re.fullmatch</code>.
                </p>
                <pre>
                  <code>{String.raw`if not re.fullmatch(r"(\d+[hms])+", text, flags=re.ASCII):`}</code>
                </pre>
              </div>
            </Pane>
          ),
        },
        { name: "Mouse", size: 16, min: "96px", content: () => <Mouse /> },
      ]}
    />
  );
}

function Mouse() {
  const studio = useStudio();
  return (
    <Pane title="Mouse">
      <label class="setting">
        <Switch
          class="toggle toggle-primary"
          checked={studio.settings().press_on_mouse_down}
          onCheckedChange={(on) => studio.pressOnMouseDown(on)}
        />
        Act When the Button Goes Down
      </label>
      <p class="muted">What runs, stops or deletes something always waits until it comes up.</p>
    </Pane>
  );
}
