import { EditorView } from "@codemirror/view";
import { cleanup, fireEvent, render, screen, within } from "@solidjs/testing-library";
import { settle } from "@ui-sdk/core/testing";
import { createSignal } from "solid-js";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { App } from "./App";
import { COMMANDS, menuCommands, pressOf, type Command } from "./commands/commands";
import type { Core, ElectricityReport, Settings, Theme } from "./core/core";
import recordedThemes from "./core/recorded-themes.json";
import { firstSettings, standInCore } from "./core/stand-in-core";
import { createStudio, StudioContext, wholePercents } from "./studio";

/** jsdom has no matchMedia: the window is as wide as each test says. */
function windowIsNarrow(narrow: boolean) {
  window.matchMedia = () => ({ matches: narrow, addEventListener() {}, removeEventListener() {} }) as unknown as MediaQueryList;
}

async function open({ settings = firstSettings, core = {} }: { settings?: Settings; core?: Partial<Core> } = {}) {
  let menu = (_id: string) => {};
  const saved = vi.fn<(settings: Settings) => Promise<void>>(async () => {});
  const all: Core = {
    ...standInCore(new URLSearchParams("platform=linux")),
    saveSettings: saved,
    // Without runs, as at a first start.
    showRuns: async () => {},
    setMenu: async (_commands, onChosen) => void (menu = onChosen),
    ...core,
  };
  const [systemDark, setSystemDark] = createSignal(true);
  const studio = createStudio({
    core: all,
    themes: await all.themes(),
    settings,
    info: { version: "1.2.3", platform: "linux" },
    systemDark,
  });
  render(() => (
    <StudioContext value={studio}>
      <App core={all} />
    </StudioContext>
  ));
  await settle();
  const press = async (key: string, init: KeyboardEventInit = {}) => {
    fireEvent.keyDown(document.activeElement ?? document.body, { key, ...init });
    await settle();
  };
  const chooseInMenu = async (id: string) => {
    menu(id);
    await settle();
  };
  return { studio, saved, press, chooseInMenu, setSystemDark };
}

const heading = () => screen.getByRole("heading", { level: 1 }).textContent;
const background = () => document.documentElement.style.getPropertyValue("--c-background");
const colorOf = (name: string) => (recordedThemes as Theme[]).find((theme) => theme.name === name)!.colors.background;

beforeEach(() => windowIsNarrow(false));

describe("the screens", () => {
  it("each have a key, one sentence and one action", async () => {
    const { press } = await open();
    for (const [key, name] of ["Runs", "Write", "Flow", "Store", "Compare"].entries()) {
      await press(String(key));
      expect(heading()).toBe(name);
      const panel = within(screen.getByRole("tabpanel"));
      expect(panel.getAllByText(/^[A-Z][^.]*\.$/)).toHaveLength(1);
      expect(panel.getAllByRole("button")).toHaveLength(1);
    }
  });

  it("show the folder once one is open, and keep the old one when the person changes their mind", async () => {
    const chooseFolder = vi.fn(() => standInCore(new URLSearchParams()).chooseFolder());
    const { press } = await open({ core: { chooseFolder } });
    fireEvent.click(screen.getByRole("button", { name: "Open a Folder to Begin…" }));
    await vi.waitFor(() => expect(heading()).toBe("issue.yml"));
    expect(screen.getByText("~/code/parse-duration/issue.yml")).toBeTruthy();
    chooseFolder.mockResolvedValue(null);
    await press("o", { ctrlKey: true });
    expect(chooseFolder).toHaveBeenCalledTimes(2);
    expect(screen.getByText("~/code/parse-duration/issue.yml")).toBeTruthy();
  });

  it("open the folder of the last time at the start", async () => {
    const openLastFolder = () => standInCore(new URLSearchParams()).chooseFolder();
    const { studio } = await open({ core: { openLastFolder } });
    expect(studio.folder()?.folder.files.map(({ path }) => path)).toContain("issue.yml");
  });

  it("offer the other folders that were opened lately, there and in the palette", async () => {
    const opened = await standInCore(new URLSearchParams()).chooseFolder();
    const openRecentFolder = vi.fn(async (path: string) => ({ ...opened!, path }));
    const recentFolders = async () => ["~/one", "~/two"];
    const { press } = await open({ core: { openRecentFolder, recentFolders } });
    fireEvent.click(within(screen.getByRole("region", { name: "Opened Lately" })).getByText("~/one"));
    await vi.waitFor(() => expect(heading()).toBe("issue.yml"));
    expect(openRecentFolder).toHaveBeenCalledWith("~/one");
    await press("0");
    expect(within(screen.getByRole("region", { name: "Opened Lately" })).queryByText("~/one")).toBeNull();
    await press("k", { ctrlKey: true });
    fireEvent.input(screen.getByRole("combobox"), { target: { value: "two" } });
    await settle();
    await press("Enter");
    expect(openRecentFolder).toHaveBeenLastCalledWith("~/two");
  });

  it("tell the person when something fails", async () => {
    await open({ core: { chooseFolder: () => Promise.reject(new Error("Can't save studio.json")) } });
    fireEvent.click(screen.getByRole("button", { name: "Open a Folder to Begin…" }));
    await settle();
    expect(screen.getByText("Can't save studio.json")).toBeTruthy();
  });
});

describe("leaving the window", () => {
  /** The stand-in's folder with a change that isn't saved, on another screen, and the window asked to close. */
  async function leaveUnsaved() {
    let ask = () => {};
    const leave = vi.fn(async () => {});
    const setUnsaved = vi.fn(async (_unsaved: boolean) => {});
    const onLeave: Core["onLeave"] = async (asked) => void (ask = () => asked([], []));
    const { studio, press } = await open({ core: { leave, setUnsaved, onLeave } });
    await press("o", { ctrlKey: true });
    await vi.waitFor(() => expect(heading()).toBe("issue.yml"));
    const view = EditorView.findFromDOM(document.querySelector<HTMLElement>(".cm-editor")!)!;
    view.dispatch({ changes: { from: 0, insert: "# mine\n" } });
    await settle();
    expect(setUnsaved).toHaveBeenLastCalledWith(true);
    studio.show("runs");
    await settle();
    ask();
    await settle();
    const answer = async (name: string) => {
      fireEvent.click(within(screen.getByRole("dialog", { name: "Save Your Changes?" })).getByRole("button", { name }));
      await settle();
    };
    const disk = (window as unknown as { studioDisk: Map<string, string> }).studioDisk;
    expect(leave).not.toHaveBeenCalled();
    return { answer, disk, leave, setUnsaved };
  }

  it("saves the changes first, if one wants that", async () => {
    const { answer, disk, leave, setUnsaved } = await leaveUnsaved();
    await answer("Save");
    expect(disk.get("issue.yml")).toMatch(/^# mine\n/);
    expect(setUnsaved).toHaveBeenLastCalledWith(false);
    expect(leave).toHaveBeenCalledTimes(1);
  });

  it("leaves without them, or stays", async () => {
    const { answer, disk, leave } = await leaveUnsaved();
    await answer("Cancel");
    expect(leave).not.toHaveBeenCalled();
    expect(screen.queryByRole("dialog")).toBeNull();
    cleanup();
    const again = await leaveUnsaved();
    await again.answer("Don’t Save");
    expect(again.leave).toHaveBeenCalledTimes(1);
    expect(disk.get("issue.yml")).not.toMatch(/^# mine/);
    expect(again.disk.get("issue.yml")).not.toMatch(/^# mine/);
  });

  it("shows the file that another program changed, and stays", async () => {
    const { answer, disk, leave } = await leaveUnsaved();
    disk.set("issue.yml", "theirs");
    await answer("Save");
    expect(leave).not.toHaveBeenCalled();
    expect(disk.get("issue.yml")).toBe("theirs");
    expect(heading()).toBe("issue.yml");
    expect(screen.getByRole("button", { name: /Keep Mine/ })).toBeTruthy();
  });
});

describe("electricity", () => {
  const report = {
    line: "electricity 0.3.0 in ~/bin, older than the Studio’s 0.4.0",
    news: null,
    problem: null,
    older: { place: "~/bin/electricity", version: "0.3.0", ours: "0.4.0" },
    asks: true,
    waits: false,
    path_advice: null,
  };
  const advice = { folder: "~/.local/bin", line: "fish_add_path ~/.local/bin", file: null };
  const replaced = { ...report, line: "electricity 0.4.0 in ~/bin", older: null, asks: false };
  const press = async (name: string | RegExp) => {
    fireEvent.click(screen.getByRole("button", { name }));
    await settle();
  };

  it("is said in one line, with what was just done", async () => {
    const found = { ...replaced, news: "electricity 0.4.0 is in ~/bin now" };
    await open({ core: { lookForElectricity: async () => found } });
    expect(screen.getByText("electricity 0.4.0 in ~/bin")).toBeTruthy();
    expect(screen.getByText("electricity 0.4.0 is in ~/bin now")).toBeTruthy();
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  it("of somebody else is only replaced after a yes that names both versions", async () => {
    const replaceElectricity = vi.fn<Core["replaceElectricity"]>(async (_asked, replace) =>
      replace ? { ...replaced, news: "Replaced" } : { ...report, asks: false },
    );
    const { studio, press: key } = await open({ core: { lookForElectricity: async () => report, replaceElectricity } });
    const asked = screen.getByRole("dialog", { name: "Replace the Older electricity?" });
    expect(asked.textContent).toContain("~/bin/electricity is electricity 0.3.0. This Studio brings 0.4.0.");
    // Nothing else can be started meanwhile.
    await key("3");
    expect(heading()).toBe("Runs");
    await press("Keep 0.3.0");
    expect(replaceElectricity).toHaveBeenLastCalledWith(report.older, false);
    expect(screen.queryByRole("dialog")).toBeNull();
    // The line leads to the question again.
    await press(/older than the Studio’s 0.4.0/);
    await press("Replace It with 0.4.0");
    expect(replaceElectricity).toHaveBeenLastCalledWith(report.older, true);
    expect(studio.electricity.older()).toBeNull();
    expect(screen.getByText("Replaced")).toBeTruthy();
  });

  it("asks with a dialog that is shown once, not again and again", async () => {
    // Showing it sets this attribute. An error is what ends a loop: nothing else gets its turn.
    let shown = 0;
    const setAttribute = Object.getOwnPropertyDescriptor(Element.prototype, "setAttribute")!.value as Element["setAttribute"];
    const spy = vi.spyOn(Element.prototype, "setAttribute").mockImplementation(function (this: Element, name, value) {
      if (name === "popover" && this.matches(".kit-dialog") && ++shown > 5) throw new Error("the dialog is shown without end");
      setAttribute.call(this, name, value);
    });
    let answer = (_report: ElectricityReport) => {};
    const lookForElectricity = () => new Promise<ElectricityReport>((resolve) => (answer = resolve));
    await open({ core: { lookForElectricity } });
    answer(report);
    await settle();
    spy.mockRestore();
    expect(screen.getByRole("dialog", { name: "Replace the Older electricity?" })).toBeTruthy();
    expect(shown).toBe(1);
  });

  it("is only left as it is when the question is closed", async () => {
    const replaceElectricity = vi.fn<Core["replaceElectricity"]>();
    const { press: key } = await open({ core: { lookForElectricity: async () => report, replaceElectricity } });
    await key("Escape");
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(replaceElectricity).not.toHaveBeenCalled();
  });

  it("comes with the line that a shell needs, after any question", async () => {
    const lookForElectricity = async () => ({ ...report, path_advice: advice });
    await open({ core: { lookForElectricity, replaceElectricity: async () => replaced } });
    expect(screen.queryByText(advice.line)).toBeNull();
    await press("Replace It with 0.4.0");
    const said = screen.getByRole("dialog", { name: "Use electricity in a Terminal" });
    expect(said.textContent).toContain("run this once:fish_add_path ~/.local/bin");
    await press("OK");
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  it("that can't be put in place is an error", async () => {
    const failed = { ...replaced, line: "electricity isn’t installed", problem: "Can't install it" };
    await open({ core: { lookForElectricity: async () => failed } });
    expect(screen.getByText("Can't install it")).toBeTruthy();
  });
});

describe("the themes", () => {
  it("are previewed with the arrow keys and used with Enter", async () => {
    const { press, saved } = await open();
    await press(",", { ctrlKey: true });
    expect(document.activeElement).toBe(screen.getByRole("listbox", { name: "Themes" }));
    await press("ArrowRight");
    expect(background()).toBe(colorOf("catppuccin-latte"));
    expect(saved).not.toHaveBeenCalled();
    await press("Enter");
    expect(saved).toHaveBeenCalledWith({ ...firstSettings, theme: "catppuccin-latte" });
  });

  it("come back when a preview is closed without using it", async () => {
    const { press, saved } = await open();
    await press(",", { ctrlKey: true });
    await press("ArrowUp");
    expect(background()).toBe(colorOf("gruvbox-dark"));
    await press("Escape");
    expect(heading()).toBe("Runs");
    expect(background()).toBe(colorOf("catppuccin-mocha"));
    expect(saved).not.toHaveBeenCalled();
  });

  it("follow the system, with one for its dark and one for its light", async () => {
    const { press, setSystemDark } = await open({ settings: { ...firstSettings, theme: "nord" } });
    await press(",", { ctrlKey: true });
    fireEvent.click(screen.getByRole("button", { name: /Follow the System/ }));
    await settle();
    expect(background()).toBe(colorOf("nord"));
    setSystemDark(false);
    await settle();
    expect(background()).toBe(colorOf("catppuccin-latte"));
    expect(screen.getByRole("option", { name: /Nord/ }).textContent).toContain("✓ Dark");
    expect(screen.getByRole("option", { name: /Latte/ }).textContent).toContain("✓ Light");
  });

  it("go on to the next one with T, on every screen", async () => {
    const { press, saved } = await open();
    await press("T", { shiftKey: true });
    expect(saved).toHaveBeenCalledWith({ ...firstSettings, theme: "catppuccin-latte" });
  });
});

describe("a theme that is being changed", () => {
  const nameIt = async (name: string) => {
    fireEvent.input(screen.getByRole("textbox", { name: "Name" }), { target: { value: name } });
    await settle();
    fireEvent.click(screen.getByRole("button", { name: "Make It" }));
    await settle();
  };

  it("goes into the new one that is made from it, without a question", async () => {
    const { studio } = await open();
    studio.makeOwnTheme();
    await settle();
    await nameIt("ink");
    await studio.setColor("background", "#101010");
    await settle();
    studio.makeOwnTheme();
    await settle();
    expect(studio.leaving()).toBeNull();
    await nameIt("ink-2");
    expect([studio.usedTheme(), studio.own.edited(), background()]).toEqual(["ink-2", null, "#101010"]);
  });

  it("stays on show when a file can't be saved and the window doesn't close", async () => {
    let ask = (_runs: string[], _tries: string[]) => {};
    const { press, studio } = await open({ core: { onLeave: async (asked) => void (ask = asked) } });
    await press("o", { ctrlKey: true });
    await vi.waitFor(() => expect(heading()).toBe("issue.yml"));
    const view = EditorView.findFromDOM(document.querySelector<HTMLElement>(".cm-editor")!)!;
    view.dispatch({ changes: { from: 0, insert: "# mine\n" } });
    await settle();
    // A copy of a theme that isn't in use is only shown.
    studio.openSettings();
    await settle();
    await press("ArrowRight");
    await press("d");
    await nameIt("paper");
    await studio.setColor("background", "#fafafa");
    await settle();
    expect([studio.own.edited(), studio.usedTheme()]).toEqual(["paper", "catppuccin-mocha"]);

    (window as unknown as { studioDisk: Map<string, string> }).studioDisk.set("issue.yml", "theirs");
    ask([], []);
    await settle();
    fireEvent.click(within(screen.getByRole("dialog", { name: "Save Your Changes?" })).getByRole("button", { name: "Save" }));
    await settle();
    expect(heading()).toBe("issue.yml");
    expect([studio.own.edited(), background()]).toEqual(["paper", "#fafafa"]);
  });
});

describe("a theme that isn't there", () => {
  it("is shown as Catppuccin Mocha, and the next one comes after that", async () => {
    const { press, saved } = await open({ settings: { ...firstSettings, theme: "gone" } });
    expect(background()).toBe(colorOf("catppuccin-mocha"));
    await press("T", { shiftKey: true });
    expect(saved).toHaveBeenCalledWith({ ...firstSettings, theme: "catppuccin-latte" });
  });
});

describe("the settings in a narrow window", () => {
  it("have the themes in a drawer that opens with them", async () => {
    windowIsNarrow(true);
    const { press, studio } = await open();
    await press(",", { ctrlKey: true });
    expect(within(screen.getByRole("dialog", { name: "Model and Themes" })).getByRole("listbox")).toBeTruthy();
    studio.setDrawerOpen(false);
    await settle();
    expect(heading()).toBe("Settings");
    await press("b", { ctrlKey: true });
    expect(studio.drawerOpen()).toBe(true);
  });
});

describe("the commands", () => {
  it("are found in the palette, which leaves out what can't be done now", async () => {
    const { press } = await open();
    await press("k", { ctrlKey: true });
    const names = screen.getAllByRole("option").map((option) => option.textContent);
    expect(names).toContain("Settings…Ctrl+,");
    expect(names.join()).not.toContain("Close");
    fireEvent.input(screen.getByRole("combobox"), { target: { value: "store" } });
    await settle();
    await press("Enter");
    expect(heading()).toBe("Store");
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  it("leave plain keys to a text field and to an open dialog", async () => {
    const { press } = await open();
    await press("k", { ctrlKey: true });
    await press("3");
    expect(heading()).toBe("Runs");
    await press("k", { ctrlKey: true });
    await press("?", { shiftKey: true });
    await press("3");
    expect(heading()).toBe("Runs");
  });

  it("run once when the native menu hears the same key press", async () => {
    const { press, chooseInMenu, studio } = await open();
    await press("k", { ctrlKey: true });
    await chooseInMenu("palette.open");
    expect(studio.paletteOpen()).toBe(true);
  });

  it("of the window before a run start it once, whether the menu, the page or both hear them", async () => {
    for (const heardBy of [["menu"], ["menu", "page"], ["page", "menu"]]) {
      const startRun = vi.fn<Core["startRun"]>(async () => "issue");
      const { press, chooseInMenu, studio } = await open({ core: { startRun } });
      await press("o", { ctrlKey: true });
      await vi.waitFor(() => expect(studio.writing.documentPath()).toBe("issue.yml"));
      await studio.runDocument();
      (await screen.findByRole("textbox", { name: "issue optional" })).focus();
      const hear = (by: string) => (by === "menu" ? chooseInMenu("run.start") : press("Enter", { ctrlKey: true }));
      await Promise.all(heardBy.map(hear));
      expect(startRun, heardBy.join()).toHaveBeenCalledTimes(1);
      cleanup();
    }
  });

  it("can't be started past an open dialog, except the one that opened it", async () => {
    const { press, chooseInMenu, studio } = await open();
    for (const [opener, isOpen] of [
      ["palette.open", studio.paletteOpen],
      ["help.open", studio.helpOpen],
    ] as const) {
      await chooseInMenu(opener);
      expect(isOpen()).toBe(true);
      for (const { id } of menuCommands().filter(({ id }) => id !== opener)) await chooseInMenu(id);
      fireEvent.click(within(screen.getByLabelText("Keys")).getByText("Next Theme"));
      await press("o", { ctrlKey: true });
      expect([studio.paletteOpen(), studio.helpOpen()].filter(Boolean)).toHaveLength(1);
      expect([heading(), background(), studio.folder()]).toEqual(["Runs", colorOf("catppuccin-mocha"), null]);
      await chooseInMenu(opener);
      expect(isOpen()).toBe(false);
    }
  });

  it("don't run from the native menu for a key press that the page ignores", async () => {
    const { press, chooseInMenu, studio } = await open();
    // The key is held down.
    await press("k", { ctrlKey: true, repeat: true });
    await chooseInMenu("palette.open");
    expect(studio.paletteOpen()).toBe(false);
    // Something in the page used the key.
    const use = (event: Event) => event.preventDefault();
    document.body.addEventListener("keydown", use);
    await press(",", { ctrlKey: true });
    document.body.removeEventListener("keydown", use);
    await chooseInMenu("settings.open");
    expect(heading()).toBe("Runs");
    // A dialog is open, and the page keeps the key from the system.
    await press("k", { ctrlKey: true });
    expect(fireEvent.keyDown(document.activeElement!, { key: "o", ctrlKey: true })).toBe(false);
  });

  it("run from the native menu", async () => {
    const { chooseInMenu } = await open();
    await chooseInMenu("screen.flow");
    expect(heading()).toBe("Flow");
  });

  it("are all in the help sheet, with their keys", async () => {
    const { press } = await open();
    await press("?", { shiftKey: true });
    const help = within(screen.getByRole("dialog", { name: "Help" }));
    for (const { name } of COMMANDS.filter(({ keys }) => keys)) expect(help.getAllByText(name).length, name).toBeGreaterThan(0);
    expect(help.getByText("Circuitry Studio 1.2.3")).toBeTruthy();
  });

  it("have a name in Title Case, an id and keys of their own", () => {
    const small = /^(a|the|to|of|and|from|here|in|is|with)$/;
    for (const { name } of COMMANDS)
      for (const [index, word] of name.split(" ").entries())
        expect(/^[A-Z]/.test(word) || (index > 0 && small.test(word)), name).toBe(true);
    expect(new Set(COMMANDS.map(({ id }) => id)).size).toBe(COMMANDS.length);
    // No key does two things on one screen, but the part of it that has the focus takes some before the others,
    // and a command can stand in for one that is everywhere else.
    for (const here of new Set(COMMANDS.map(({ screen }) => screen))) {
      const own = COMMANDS.filter(({ keys, screen }) => keys && (screen === undefined || screen === here));
      const keys = own.map(({ keys, run, screen, insteadOf }) => (run && !insteadOf ? keys : `${insteadOf ?? screen} ${keys}`));
      expect(new Set(keys).size, here).toBe(keys.length);
    }
  });

  it("wait for the release of the mouse button when they are marked so", () => {
    const stop: Command = { id: "run.stop", name: "Stop", waitsForRelease: true };
    expect(pressOf(stop)).toBe("off");
    expect(pressOf({ id: "help", name: "Help" })).toBeUndefined();
  });

  it("make the native menu", () => {
    expect(menuCommands()).toContainEqual({
      id: "folder.open",
      name: "Open a Folder…",
      place: "file",
      accelerator: "CmdOrCtrl+O",
    });
    expect(menuCommands()).toContainEqual({ id: "help.open", name: "Help", place: "help", accelerator: null });
  });
});

describe("the mouse", () => {
  const down = (target: Element) =>
    target.dispatchEvent(
      new PointerEvent("pointerdown", {
        bubbles: true,
        cancelable: true,
        composed: true,
        button: 0,
        isPrimary: true,
        pointerType: "mouse",
      }),
    );

  it("acts when its button goes down, until the setting turns that off", async () => {
    const { studio } = await open();
    down(screen.getByRole("button", { name: /Help/ }));
    await settle();
    expect(studio.helpOpen()).toBe(true);
    studio.setHelpOpen(false);
    studio.pressOnMouseDown(false);
    await settle();
    down(screen.getByRole("button", { name: /Help/ }));
    await settle();
    expect(studio.helpOpen()).toBe(false);
  });
});

describe("the sizes of panes", () => {
  it("are saved in whole percents that add up to 100", async () => {
    expect(wholePercents([33.3, 33.3, 33.4])).toEqual([33, 33, 34]);
    const { studio, saved } = await open();
    studio.rememberPanes("settings", [30.4, 20.2, 49.4]);
    await settle();
    expect(saved).toHaveBeenCalledWith({ ...firstSettings, panes: { settings: [30, 20, 50] } });
  });
});
