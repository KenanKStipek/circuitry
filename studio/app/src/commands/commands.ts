import type { MenuCommand, MenuPlace } from "../core/core";
import { SCREEN_NAMES, TABS, type Screen, type Studio } from "../studio";
import { isTryGoing } from "../trying/trying";
import { accelerator } from "./keys";

/**
 * One thing a person can do. This table is the only place that knows it: the keyboard, the command
 * palette, the native menu, the key line and the help sheet are all made from it.
 */
export type Command = {
  id: string;
  /** In Title Case, as it's shown everywhere. */
  name: string;
  /** Like `mod+k`: see keys.ts. */
  keys?: string;
  /** The one screen it belongs to. Without it, it's everywhere. */
  screen?: Screen;
  /** The command whose keys it has: one of everywhere else, or one of its own screen that can't be done at the same time. */
  insteadOf?: string;
  /** Where it is in the native menu, if it's there. */
  menu?: MenuPlace;
  /** Whether it's in the key line: on every screen, or only on those with a tab. */
  keyLine?: "always" | "tabs" | "end";
  /** It leaves the key line to the screen's own commands while a file or a run is open there. */
  givesWay?: true;
  /** It runs, stops or deletes something, or can't be undone: the mouse acts when its button comes up. */
  waitsForRelease?: true;
  /** Whether it can be done now. Without it, always. */
  when?: (studio: Studio) => boolean;
  /** What it does. Without it, the part of the screen that has the focus does it, and here are only its keys. */
  run?: (studio: Studio) => void;
};

const isRunOpen = ({ watching }: Pick<Studio, "watching">) => watching.run() !== null;
const hasRuns = ({ watching }: Studio) => (watching.list()?.lines.length ?? 0) > 0;
const isChangingTheme = (studio: Studio) => studio.screen() === "settings" && studio.own.edited() !== null;

/** Whether the form of a question that is still open is on the page. */
const isAsked = (studio: Studio) => {
  const id = studio.questionHere();
  return id !== null && studio.answering.questions().some((line) => line.id === id);
};
const canChoose = ({ answering }: Studio) =>
  answering.opened()?.state.form.fields.some(({ options }) => options !== null) ?? false;

export const COMMANDS: Command[] = [
  { id: "themes.move", name: "Theme", keys: "arrows", screen: "settings", keyLine: "always" },
  { id: "themes.use", name: "Use", keys: "enter", screen: "settings", keyLine: "always" },
  {
    id: "folder.open",
    name: "Open a Folder…",
    keys: "mod+o",
    menu: "file",
    keyLine: "tabs",
    givesWay: true,
    run: (studio) => studio.openFolder(),
  },
  {
    id: "file.new",
    name: "New Document…",
    keys: "mod+n",
    menu: "file",
    when: (studio) => studio.folder() !== null,
    run: (studio) => studio.newDocument(),
  },
  {
    id: "file.save",
    name: "Save",
    keys: "mod+s",
    menu: "file",
    keyLine: "always",
    when: (studio) => (studio.screen() === "write" ? studio.writing.active() !== null : isChangingTheme(studio)),
    run: (studio) => void (isChangingTheme(studio) ? studio.own.save() : studio.writing.saveShown()),
  },
  {
    id: "file.close",
    name: "Close the File",
    screen: "write",
    menu: "file",
    when: (studio) => studio.writing.active() !== null,
    run: (studio) => studio.closeFile(studio.writing.active()!),
  },
  {
    id: "run.start",
    name: "Run",
    keys: "mod+enter",
    menu: "file",
    keyLine: "always",
    waitsForRelease: true,
    when: (studio) => studio.documentToRun() !== null,
    run: (studio) => void studio.runDocument(),
  },
  {
    id: "run.with",
    name: "Run With…",
    keys: "mod+shift+enter",
    menu: "file",
    when: (studio) => studio.documentToRun() !== null,
    run: (studio) => void studio.runDocument(true),
  },
  {
    id: "run.stop",
    name: "Stop the Run",
    menu: "file",
    waitsForRelease: true,
    when: (studio) => studio.watching.canStop(),
    run: (studio) => void studio.watching.stop(),
  },
  {
    id: "question.next",
    name: "Go to the Question",
    keys: "a",
    menu: "view",
    keyLine: "always",
    when: (studio) => studio.answering.questions().length > 0,
    run: (studio) => studio.nextQuestion(),
  },
  ...(["flow", "runs"] as const).flatMap((screen): Command[] => [
    {
      id: `${screen}.choose`,
      name: "Choose",
      keys: "1-9",
      screen,
      keyLine: "always",
      when: (studio) => isAsked(studio) && canChoose(studio),
    },
    {
      id: `${screen}.answer`,
      insteadOf: "run.start",
      name: "Answer",
      keys: "mod+enter",
      screen,
      keyLine: "always",
      waitsForRelease: true,
      when: isAsked,
      run: ({ answering }) => void answering.send(),
    },
    {
      id: `${screen}.later`,
      insteadOf: `${screen}.out`,
      name: "Later",
      keys: "escape",
      screen,
      keyLine: "always",
      when: isAsked,
    },
  ]),
  { id: "runs.move", name: "Select", keys: "arrows", screen: "runs", keyLine: "always", when: hasRuns },
  { id: "runs.open", name: "Open", keys: "enter", screen: "runs", keyLine: "always", when: hasRuns },
  {
    id: "runs.dismiss",
    name: "Dismiss",
    keys: "x",
    screen: "runs",
    keyLine: "always",
    waitsForRelease: true,
    when: ({ watching }) => watching.list()?.lines.find(({ id }) => id === watching.line())?.group === "finished",
    run: ({ watching }) => void watching.dismiss(watching.line()!),
  },
  {
    id: "runs.goOn",
    name: "Go On with the Run",
    keys: "g",
    screen: "runs",
    keyLine: "always",
    waitsForRelease: true,
    when: (studio) => Boolean(studio.pausedHere()?.answered),
    run: (studio) => void studio.answering.goOn(studio.pausedHere()!.answered!),
  },
  ...(["runs", "flow"] as const).map((screen): Command => ({
    id: `${screen}.forget`,
    ...(screen === "runs" ? { insteadOf: "runs.dismiss" } : {}),
    name: "Forget This Run…",
    keys: "x",
    screen,
    keyLine: "always",
    when: (studio) => studio.pausedHere() !== null,
    run: (studio) => studio.answering.askToForget(studio.pausedHere()!.runId, studio.pausedHere()!.name),
  })),
  { id: "runs.files", name: "Open a Run’s Files…", menu: "file", run: (studio) => void studio.openRunFiles() },
  {
    id: "flow.in",
    name: "In",
    keys: "enter",
    screen: "flow",
    keyLine: "always",
    when: (studio) => isRunOpen(studio) && !isAsked(studio),
  },
  {
    id: "flow.out",
    name: "Out",
    keys: "escape",
    screen: "flow",
    keyLine: "always",
    when: (studio) => isRunOpen(studio) && !isAsked(studio),
  },
  { id: "store.move", name: "Select", keys: "arrows", screen: "store", keyLine: "always", when: isRunOpen },
  { id: "store.open", name: "Open", keys: "enter", screen: "store", keyLine: "always", when: isRunOpen },
  {
    id: "store.out",
    name: "Back to the Values",
    keys: "escape",
    screen: "store",
    when: isRunOpen,
    run: (studio) => studio.storeControls()?.focusValues(),
  },
  ...(["flow", "store"] as const).map((screen): Command => ({
    id: `${screen}.follow`,
    name: "Follow",
    keys: "f",
    screen,
    keyLine: "always",
    when: isRunOpen,
    run: ({ watching }) => watching.toggleFollowing(),
  })),
  ...(["write", "flow", "store"] as const).map((screen): Command => ({
    id: `${screen}.try`,
    name: "Try Step",
    keys: "r",
    screen,
    keyLine: "always",
    when: (studio) => studio.stepHere() !== null,
    run: (studio) => void studio.tryStep(),
  })),
  {
    id: "flow.goOn",
    name: "Go On from Here",
    keys: "g",
    screen: "flow",
    keyLine: "always",
    when: (studio) => studio.stepHere() !== null,
    run: (studio) => void studio.goOnFromHere(),
  },
  ...(["flow", "store"] as const).map((screen): Command => ({
    id: `${screen}.reference`,
    name: "Copy Reference",
    keys: "y",
    screen,
    keyLine: "always",
    when: ({ watching }) =>
      isRunOpen({ watching }) && (screen === "flow" ? watching.selected() : watching.selectedValue()) !== null,
    run: (studio) => void studio.copyReference(),
  })),
  {
    id: "store.copy",
    name: "Copy Value",
    keys: "c",
    screen: "store",
    keyLine: "always",
    when: ({ watching }) => Boolean(watching.value()?.value),
    run: (studio) => studio.copyValue(),
  },
  {
    id: "store.search",
    name: "Search",
    keys: "/",
    screen: "store",
    keyLine: "always",
    when: isRunOpen,
    run: (studio) => studio.storeControls()?.search(),
  },
  {
    id: "flow.numbers",
    name: "Switch Time, Tokens and Cost",
    keys: "n",
    screen: "flow",
    when: isRunOpen,
    run: (studio) => studio.nextNumbers(),
  },
  {
    id: "try.start",
    insteadOf: "run.start",
    name: "Try",
    keys: "mod+enter",
    screen: "try",
    keyLine: "always",
    waitsForRelease: true,
    run: ({ trying }) => void trying.try(),
  },
  {
    id: "try.model",
    name: "Add a Model",
    keys: "m",
    screen: "try",
    keyLine: "always",
    when: ({ trying }) => trying.step()?.as_it_ran.model != null,
    run: ({ trying }) => trying.openModels(),
  },
  {
    id: "try.goOn",
    name: "Go On with This Reply",
    keys: "g",
    screen: "try",
    keyLine: "always",
    waitsForRelease: true,
    when: ({ trying }) => trying.chosenTry()?.status === "done",
    run: (studio) => void studio.goOnWithReply(studio.trying.chosen()),
  },
  {
    id: "try.keep",
    insteadOf: "file.save",
    name: "Keep This Prompt",
    keys: "mod+s",
    screen: "try",
    keyLine: "always",
    when: ({ trying }) => trying.isEdited(),
    run: ({ trying }) => void trying.keep(),
  },
  {
    id: "try.stop",
    name: "Stop the Try",
    keys: "s",
    screen: "try",
    waitsForRelease: true,
    when: ({ trying }) => trying.chosenTry() !== null && isTryGoing(trying.chosenTry()!),
    run: ({ trying }) => void trying.stop(trying.chosen()),
  },
  {
    id: "try.close",
    name: "Close the Try",
    keys: "x",
    screen: "try",
    waitsForRelease: true,
    when: ({ trying }) => trying.chosenTry() !== null,
    run: ({ trying }) => void trying.close(trying.chosen()),
  },
  { id: "try.back", name: "Back", keys: "escape", screen: "try", keyLine: "always", run: (studio) => studio.backFromTrying() },
  {
    id: "text.find",
    name: "Find and Replace",
    keys: "mod+f",
    screen: "write",
    menu: "view",
    when: (studio) => studio.writing.active() !== null,
    run: (studio) => studio.writing.find(),
  },
  {
    id: "text.problem",
    name: "Next Problem",
    keys: "f8",
    screen: "write",
    keyLine: "always",
    when: ({ writing }) => writing.counts().errors + writing.counts().warnings > 0,
    run: (studio) => studio.writing.nextProblem(),
  },
  {
    id: "text.fix",
    name: "Fix the Problem",
    keys: "mod+.",
    screen: "write",
    keyLine: "always",
    when: (studio) => studio.writing.canFix(),
    run: (studio) => studio.writing.fix(),
  },
  {
    id: "text.goto",
    name: "Go to the Step That Is Read",
    keys: "f12",
    screen: "write",
    when: (studio) => studio.writing.canGoTo(),
    run: (studio) => studio.writing.goToRead(),
  },
  ...TABS.map((tab, index): Command => ({
    id: `screen.${tab}`,
    name: SCREEN_NAMES[tab],
    keys: String(index),
    menu: "view",
    run: (studio) => studio.show(tab),
  })),
  {
    id: "themes.next",
    name: "Next Theme",
    keys: "shift+t",
    menu: "view",
    keyLine: "always",
    givesWay: true,
    run: (studio) => studio.nextTheme(),
  },
  {
    id: "themes.copy",
    name: "Make a Copy…",
    keys: "d",
    screen: "settings",
    keyLine: "always",
    run: (studio) => studio.copyTheme(),
  },
  { id: "themes.own", name: "Make Your Own Theme…", run: (studio) => studio.makeOwnTheme() },
  {
    id: "themes.rename",
    name: "Rename the Theme…",
    screen: "settings",
    when: (studio) => studio.shownTheme().own !== null,
    run: (studio) => studio.renameTheme(),
  },
  {
    id: "themes.delete",
    name: "Delete the Theme…",
    screen: "settings",
    when: (studio) => studio.shownTheme().own !== null,
    run: (studio) => studio.own.askDelete(studio.shownTheme()),
  },
  {
    id: "drawing.fit",
    name: "Fit the Drawing",
    keys: "z",
    menu: "view",
    keyLine: "tabs",
    when: (studio) => studio.drawing()?.isLarger() ?? false,
    run: (studio) => studio.drawing()?.toggleFit(),
  },
  {
    id: "drawer.toggle",
    name: "Left Pane",
    keys: "mod+b",
    keyLine: "always",
    when: (studio) => studio.drawerTitle() !== null,
    run: (studio) => studio.setDrawerOpen(!studio.drawerOpen()),
  },
  {
    id: "electricity.replace",
    name: "Replace the Older Electricity…",
    when: (studio) => studio.electricity.older() !== null,
    run: (studio) => studio.electricity.ask(),
  },
  {
    id: "settings.open",
    name: "Settings…",
    keys: "mod+,",
    menu: "app",
    keyLine: "tabs",
    givesWay: true,
    when: (studio) => studio.screen() !== "settings",
    run: (studio) => studio.openSettings(),
  },
  {
    id: "settings.close",
    name: "Close",
    keys: "escape",
    screen: "settings",
    keyLine: "always",
    run: (studio) => studio.closeSettings(),
  },
  {
    id: "palette.open",
    name: "Commands",
    keys: "mod+k",
    menu: "view",
    keyLine: "always",
    run: (studio) => studio.setPaletteOpen(!studio.paletteOpen()),
  },
  {
    id: "help.open",
    name: "Help",
    keys: "?",
    menu: "help",
    keyLine: "end",
    run: (studio) => studio.setHelpOpen(!studio.helpOpen()),
  },
];

/** Whether the command can be done on this screen now. */
export function isAvailable(command: Command, studio: Studio): boolean {
  return (command.screen === undefined || command.screen === studio.screen()) && (command.when?.(studio) ?? true);
}

/** Whether the command can be started now. While a dialog is open, only the command that opened it can. */
export function canRun(command: Command, studio: Studio): boolean {
  const opener = studio.paletteOpen()
    ? "palette.open"
    : studio.helpOpen()
      ? "help.open"
      : studio.newDocumentOpen()
        ? "file.new"
        : studio.asks() || studio.electricity.asking() || studio.electricity.advice()
          ? "none"
          : null;
  return command.run !== undefined && isAvailable(command, studio) && (opener === null || command.id === opener);
}

/** Starts a command, if that can be done now. The keyboard, the native menu, the palette and the key line all do it here. */
export function runCommand(id: string, studio: Studio) {
  const command = COMMANDS.find((command) => command.id === id);
  if (command && canRun(command, studio)) command.run?.(studio);
}

/** The command that is meant when the native menu tells of `id`: it hears a key before the page does. */
export const hereFor = (id: string, studio: Studio): string =>
  COMMANDS.find((command) => command.insteadOf === id && command.screen !== undefined && isAvailable(command, studio))?.id ?? id;

/** The commands in the key line now. */
export function keyLineCommands(studio: Studio): Command[] {
  const isSettings = studio.screen() === "settings" || studio.screen() === "try";
  const isWriting = studio.screen() === "write" && studio.writing.active() !== null;
  const isWatching = (studio.screen() === "flow" || studio.screen() === "store") && isRunOpen(studio);
  return COMMANDS.filter(
    (command) =>
      command.keyLine &&
      isAvailable(command, studio) &&
      !(command.keyLine === "tabs" && isSettings) &&
      !(command.givesWay && (isWriting || isWatching || studio.screen() === "try")) &&
      !(command.id === "palette.open" && studio.screen() === "try" && !studio.narrow()),
  );
}

/** The table as the native menu wants it. */
export function menuCommands(): MenuCommand[] {
  return COMMANDS.flatMap(({ id, name, keys, menu }) =>
    menu ? [{ id, name, place: menu, accelerator: accelerator(keys) }] : [],
  );
}

/** What the mouse does with a control for this command: see kit/press.ts. */
export const pressOf = (command: Command) => (command.waitsForRelease ? "off" : undefined);
