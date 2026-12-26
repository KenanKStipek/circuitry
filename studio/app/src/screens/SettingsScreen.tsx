import { createSignal, For, onSettled, Show } from "solid-js";
import type { Colors, Theme } from "../core/core";
import { Pane } from "../frame/Pane";
import { Split, type SplitPart } from "../frame/Split";
import { Button } from "../kit/button";
import { Drawer } from "../kit/drawer";
import { Switch } from "../kit/switch";
import { useStudio } from "../studio";
import { themeVars } from "../themes/theme-vars";
import { FlowPreview } from "./FlowPreview";

/** What each role means, in the order of the list. */
const MEANINGS: [string, keyof Colors][] = [
  ["Background", "background"],
  ["Bars", "bg_inset"],
  ["Raised", "bg_surface"],
  ["Selection", "selection_bg"],
  ["Text", "text"],
  ["Labels", "fg_muted"],
  ["Not yet, skipped", "dim"],
  ["Border", "border"],
  ["Border in focus", "border_focused"],
  ["Running, keys", "accent_primary"],
  ["Decisions, loops", "accent_secondary"],
  ["Done", "status_done"],
  ["Failed", "error"],
  ["Warning", "warning"],
  ["Reports", "status_info"],
];

const SWATCHES = ["accent_primary", "accent_secondary", "status_done", "warning", "error", "status_info"] as const;

/** Themes, with a preview, and how the mouse works. */
export function SettingsScreen() {
  const studio = useStudio();
  const themes: SplitPart = { name: "Themes", size: 33, min: "360px", content: () => <Themes /> };
  const colors: SplitPart = { name: "Colors", size: 22, min: "270px", content: () => <ColorList /> };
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
      <Drawer open={studio.drawerOpen()} onClose={() => studio.setDrawerOpen(false)} title="Themes">
        <Themes />
      </Drawer>
    </Show>
  );
}

const COLUMNS = 2;
const STEPS: Record<string, number> = { ArrowUp: -COLUMNS, ArrowDown: COLUMNS, ArrowLeft: -1, ArrowRight: 1 };

/** The list of themes: the arrow keys show one in the whole window, Enter or a press uses it. */
function Themes() {
  const studio = useStudio();
  const [list, setList] = createSignal<HTMLElement>();
  onSettled(() => list()?.focus({ preventScroll: true }));

  const shown = () => studio.shownTheme();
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
    const next = studio.themes[studio.themes.indexOf(shown()) + step];
    if (!next) return;
    studio.preview(next);
    document.getElementById(`theme-${next.name}`)?.scrollIntoView({ block: "nearest" });
  };

  /** What a theme is used for now: always, or for the system's light or dark. */
  const use = (theme: Theme) => {
    const settings = studio.settings();
    if (!settings.follow_system) return theme.name === settings.theme ? "✓" : "";
    if (theme.name === settings.light_theme) return "✓ Light";
    return theme.name === settings.dark_theme ? "✓ Dark" : "";
  };

  return (
    <Pane title="Themes" about="The Same as osi’s">
      <div
        ref={setList}
        class="themes"
        role="listbox"
        aria-label="Themes"
        tabindex="0"
        aria-activedescendant={`theme-${shown().name}`}
        onKeyDown={onKeyDown}
      >
        <For each={studio.themes}>
          {(theme) => (
            <div
              id={`theme-${theme.name}`}
              class={["theme-card", { shown: theme === shown() }]}
              role="option"
              aria-selected={use(theme) ? "true" : "false"}
              data-press=""
              style={themeVars(theme)}
              onClick={() => {
                studio.preview(theme);
                studio.useTheme(theme);
              }}
            >
              <div class="theme-title">
                <span>{theme.title}</span>
                <span>{use(theme)}</span>
              </div>
              <div class="theme-signs" aria-hidden="true">
                <span class="running">● running</span> <span class="done">✓ done</span>
              </div>
              <div class="swatches" aria-hidden="true">
                <For each={SWATCHES}>{(role) => <i style={{ "background-color": theme.colors[role] }} />}</For>
              </div>
            </div>
          )}
        </For>
      </div>
      <div class="pane-actions">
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

function ColorList() {
  const studio = useStudio();
  const theme = () => studio.shownTheme();
  return (
    <Pane title="Colors" about={theme().title}>
      <h3 class="sub">What each one means</h3>
      <dl class="colors">
        <For each={MEANINGS}>
          {([meaning, role]) => (
            <div>
              <dt>{meaning}</dt>
              <dd>{theme().colors[role]}</dd>
              <i style={{ "background-color": theme().colors[role] }} />
            </div>
          )}
        </For>
      </dl>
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
