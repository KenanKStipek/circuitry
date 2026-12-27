import { createContext, createSignal, useContext, type Accessor } from "solid-js";
import type { AppInfo, Core, OpenedFolder, Settings, Theme, Themes } from "./core/core";
import type { DrawingControls } from "./drawing/Drawing";
import { createElectricity } from "./electricity/electricity";
import { toast } from "./kit/toast";
import { createWriting } from "./write/writing";
import { nextTheme, themeInUse, themeNamed, withFollowSystem, withTheme, withThemeInstead } from "./themes/choose-theme";
import { createOwnThemes } from "./themes/own-themes";

/** The screens with a tab, in the order of their keys, `0` to `4`. */
export const TABS = ["runs", "write", "flow", "store", "compare"] as const;
export type Tab = (typeof TABS)[number];
export type Screen = Tab | "settings";

export const SCREEN_NAMES: Record<Screen, string> = {
  runs: "Runs",
  write: "Write",
  flow: "Flow",
  store: "Store",
  compare: "Compare",
  settings: "Settings",
};

/** What the person is about to leave while these files, or a theme, have changes that aren't saved. */
export type Leaving = { files: string[]; theme: string | null; go: () => void };

export type StudioStart = { core: Core; themes: Themes; settings: Settings; info: AppInfo; systemDark: Accessor<boolean> };

/** What is on screen, and what a person can do to it. */
export function createStudio({ core, themes, settings: saved, info, systemDark }: StudioStart) {
  const [screen, setScreen] = createSignal<Screen>("runs");
  const [lastTab, setLastTab] = createSignal<Tab>("runs");
  const [settings, setSettings] = createSignal(saved);
  const [folder, setFolder] = createSignal<OpenedFolder | null>(null);
  /** The folders opened lately, the last one first. */
  const [recent, setRecent] = createSignal<string[]>([]);
  const [previewed, setPreviewed] = createSignal<string | null>(null);
  const [paletteOpen, setPaletteOpen] = createSignal(false);
  const [helpOpen, setHelpOpen] = createSignal(false);
  const [narrow, setNarrow] = createSignal(false);
  const [drawerOpen, setDrawerOpen] = createSignal(false);
  // A drawing takes its controls back while it is taken off the page.
  const [drawing, setDrawing] = createSignal<DrawingControls | null>(null, { ownedWrite: true });

  const failed = (error: unknown) => toast.error(String(error instanceof Error ? error.message : error));
  // One save after the other, so that the last change is the one that stays.
  let saving: Promise<unknown> = Promise.resolve();
  const change = (next: Settings) => {
    setSettings(next);
    saving = saving.then(() => core.saveSettings(next)).catch(failed);
  };

  const writing = createWriting({ core, failed });
  const electricity = createElectricity({ core, failed });
  const [leaving, setLeaving] = createSignal<Leaving | null>(null);
  const [newDocumentOpen, setNewDocumentOpen] = createSignal(false);
  const [differenceOpen, setDifferenceOpen] = createSignal(false);

  const own = createOwnThemes({ core, themes, failed });

  /** Goes on at once if all is saved, and asks otherwise. */
  const leave = (files: string[], theme: string | null, go: () => void) => {
    const unsaved = writing.unsaved().filter(({ path }) => files.includes(path));
    if (unsaved.length === 0 && theme === null) go();
    else setLeaving({ files: unsaved.map(({ path }) => path), theme, go });
  };
  /** Leaves the theme that is being changed, which has the whole window while it is. */
  const leaveTheme = (go: () => void) => leave([], own.edited(), go);
  const allFiles = () => writing.open().map(({ path }) => path);
  const showTab = (next: Tab) => {
    setPreviewed(null);
    setDrawerOpen(false);
    setLastTab(next);
    setScreen(next);
  };
  const showFolder = async (opening: Promise<OpenedFolder | null>, byHand: boolean) => {
    try {
      const opened = await opening;
      if (opened) setFolder(opened);
      core.recentFolders().then(setRecent, failed);
      if (!opened) return;
      if (byHand) showTab("write");
      await writing.openFolder(opened);
    } catch (error) {
      failed(error);
    }
  };

  const used = () => themeInUse(settings(), systemDark());
  /** A theme with changes that aren't saved is always the one shown, so that they can't be lost out of sight. */
  const shownName = () => own.edited() ?? previewed() ?? used();
  const allThemes = () => own.all().themes;
  /** The theme that the window has now: the one being changed, the previewed one, or the one in use. */
  const shownTheme = () => own.find(shownName()) ?? themeNamed(allThemes(), shownName());
  const use = (theme: Theme) => change(withTheme(settings(), theme));
  const copy = (title: string, from: Theme) => {
    const go = (made: Theme) => {
      // Nobody sees a difference, and it's the copy that they go on with.
      if (from.name === used()) use(made);
      setPreviewed(made.name);
      setScreen("settings");
      // In a narrow window its colors are behind the list.
      setDrawerOpen(false);
    };
    own.askCopy(title, from, go);
  };

  return {
    info,
    /** osi's themes, and after them the person's own. */
    themes: allThemes,
    /** What can be done to the person's own themes. */
    own,
    screen,
    settings,
    /** The folder that is open. */
    folder,
    paletteOpen,
    setPaletteOpen,
    helpOpen,
    setHelpOpen,
    narrow,
    setNarrow,
    drawerOpen,
    setDrawerOpen,
    /** What is in the drawer: this screen's left pane, in a window that has no room for it. */
    drawerTitle: () => {
      if (!narrow()) return null;
      return screen() === "settings" ? "Themes" : screen() === "write" && folder() ? "Files" : null;
    },
    /** The drawing on this screen, if there is one. */
    drawing,
    setDrawing,
    systemDark,
    /** The name of the theme in use. A preview doesn't change it. */
    usedTheme: used,
    shownTheme,
    show: (tab: Tab) => leaveTheme(() => showTab(tab)),
    /** The files that are open for writing. */
    writing,
    electricity,
    /** What is asked before unsaved changes are left. */
    leaving,
    stay: () => setLeaving(null),
    /** Leaves without saving, or once everything is saved. */
    async leaveNow(how: "save" | "discard") {
      const asked = leaving();
      setLeaving(null);
      if (how === "save") {
        for (const path of asked?.files ?? []) {
          if (await writing.savePath(path)) continue;
          // The question about it is in the text.
          showTab("write");
          return;
        }
      }
      if (how === "save" && asked?.theme) return void own.save(asked.go);
      if (asked?.theme) own.discard();
      asked?.go();
    },
    leaveWindow: () => leave(allFiles(), own.edited(), () => void core.leave().catch(failed)),
    closeFile: (path: string) => leave([path], null, () => writing.close(path)),
    newDocumentOpen,
    setNewDocumentOpen,
    newDocument: () =>
      leaveTheme(() => {
        showTab("write");
        setNewDocumentOpen(true);
      }),
    differenceOpen,
    setDifferenceOpen,
    openSettings() {
      setScreen("settings");
      // In a narrow window the list of themes is in the drawer, and it's what one comes for.
      setDrawerOpen(narrow());
    },
    closeSettings() {
      const close = () => {
        setPreviewed(null);
        setDrawerOpen(false);
        setScreen(lastTab());
      };
      leaveTheme(close);
    },
    /** Opens the folder of the last time, once the page is there. */
    openLastFolder: () => showFolder(core.openLastFolder(), false),
    openFolder: () => leave(allFiles(), own.edited(), () => void showFolder(core.chooseFolder(), true)),
    openRecentFolder: (path: string) => leave(allFiles(), own.edited(), () => void showFolder(core.openRecentFolder(path), true)),
    /** The other folders that were opened lately. */
    recentFolders: () => recent().filter((path) => path !== folder()?.path),
    documentExamples: () => core.documentExamples(),
    /** Shows a theme without choosing it. */
    preview(theme: Theme) {
      if (theme.name !== shownName()) leaveTheme(() => setPreviewed(theme.name));
    },
    useTheme(theme: Theme) {
      const choose = () => {
        // A theme for the other appearance stays on show, so that one sees what was chosen.
        setPreviewed(theme.name);
        use(theme);
      };
      if (theme.name === shownName()) choose();
      else leaveTheme(choose);
    },
    nextTheme() {
      const go = () => {
        const next = nextTheme(allThemes(), settings(), systemDark());
        if (!next) return;
        setPreviewed(null);
        use(next);
      };
      leaveTheme(go);
    },
    /** Makes a theme of one's own from the one in use, or from the one that is shown. */
    makeOwnTheme() {
      const make = () => copy("Make Your Own Theme", own.find(used()) ?? themeNamed(allThemes(), used()));
      // The changes to the one in use go into the new one.
      if (own.edited() === used()) make();
      else leaveTheme(make);
    },
    copyTheme: () => copy("Make a Copy", shownTheme()),
    /** Gives a role of the theme that is shown a color of its own, or with null lets it go again. */
    setColor(role: string, color: string | null) {
      const theme = shownTheme();
      // It stays on show once it is as saved, whatever the system turns to meanwhile.
      setPreviewed(theme.name);
      return own.setColor(theme, role, color);
    },
    renameTheme() {
      const from = shownName();
      const renamed = (to: string) => {
        change(withThemeInstead(settings(), from, to));
        if (previewed() === from) setPreviewed(to);
      };
      own.askRename(shownTheme(), renamed);
    },
    /** Deletes one of the person's own themes, which they have been asked about. Its base takes its place. */
    async deleteTheme(theme: Theme) {
      await own.delete(theme);
      change(withThemeInstead(settings(), theme.name, theme.own!.base));
      if (previewed() === theme.name) setPreviewed(null);
    },
    followSystem(follow: boolean) {
      const go = () => {
        setPreviewed(null);
        change(withFollowSystem(settings(), follow, allThemes(), systemDark()));
      };
      leaveTheme(go);
    },
    pressOnMouseDown: (on: boolean) => change({ ...settings(), press_on_mouse_down: on }),
    rememberPanes: (id: string, sizes: number[]) =>
      change({ ...settings(), panes: { ...settings().panes, [id]: wholePercents(sizes) } }),
  };
}

export type Studio = ReturnType<typeof createStudio>;

export const StudioContext = createContext<Studio>();
export const useStudio = () => useContext(StudioContext);

/** Sizes in whole percents that still add up to 100. */
export function wholePercents(sizes: number[]): number[] {
  const whole = sizes.slice(0, -1).map(Math.round);
  return [...whole, 100 - whole.reduce((sum, size) => sum + size, 0)];
}
