import { createContext, createSignal, flush, useContext, type Accessor } from "solid-js";
import type {
  AnsweredRun,
  AppInfo,
  Core,
  GoOnWith,
  NamedModel,
  OpenedFolder,
  PausedRun,
  Problem,
  RecentDocument,
  RunInput,
  RunModel,
  Settings,
  StartOf,
  Theme,
  Themes,
} from "./core/core";
import type { DrawingControls } from "./drawing/Drawing";
import type { StepId } from "./drawing/overlay";
import { createElectricity } from "./electricity/electricity";
import { createAnswering } from "./questions/answering";
import { createPreviewing } from "./questions/previewing";
import { nextNumbers, type Numbers } from "./flow/outline-rows";
import { toast } from "./kit/toast";
import { visible } from "./kit/quoted";
import { createModels } from "./models/models";
import { wordsOf } from "./kit/words-of";
import type { StoreControls } from "./store/ValuesPane";
import { isOver } from "./runs/on-document";
import { createWatching, lineOfAnswered } from "./runs/watching";
import { createTrying } from "./trying/trying";
import { lastOf } from "./write/last-run";
import { allSteps } from "./write/steps";
import { createWriting } from "./write/writing";
import { nextTheme, themeInUse, themeNamed, withFollowSystem, withTheme, withThemeInstead } from "./themes/choose-theme";
import { createOwnThemes } from "./themes/own-themes";

/** The screens with a tab, in the order of their keys, `0` to `4`. */
export const TABS = ["runs", "write", "flow", "store", "compare"] as const;
export type Tab = (typeof TABS)[number];
/** Trying a step is a view over the screen with a tab that it was opened from. */
export type Screen = Tab | "settings" | "try";

export const SCREEN_NAMES: Record<Screen, string> = {
  runs: "Runs",
  write: "Write",
  flow: "Flow",
  store: "Store",
  compare: "Compare",
  settings: "Settings",
  try: "Try One Step",
};

/** What the person is about to leave while these files, or a theme, have changes that aren't saved. */
export type Leaving = { files: string[]; theme: string | null; go: () => void };

/** The runs and the tries that go while the app quits, and why they couldn't be stopped, if that was tried. */
export type LeavingRuns = { runs: string[]; tries: string[]; problem: string | null };

/** A paused run. `answered` is there if it only has to be started. */
export type PausedHere = { runId: string; name: string; answered: AnsweredRun | null };

export type StudioStart = { core: Core; themes: Themes; settings: Settings; info: AppInfo; systemDark: Accessor<boolean> };

/** What is on screen, and what a person can do to it. */
export function createStudio({ core, themes, settings: saved, info, systemDark }: StudioStart) {
  const [screen, setScreen] = createSignal<Screen>("runs");
  const [lastTab, setLastTab] = createSignal<Tab>("runs");
  const [settings, setSettings] = createSignal(saved);
  const [folder, setFolder] = createSignal<OpenedFolder | null>(null);
  /** The folders opened lately, the last one first. */
  const [recent, setRecent] = createSignal<string[]>([]);
  const [recentDocuments, setRecentDocuments] = createSignal<RecentDocument[]>([]);
  const [previewed, setPreviewed] = createSignal<string | null>(null);
  const [paletteOpen, setPaletteOpen] = createSignal(false);
  const [helpOpen, setHelpOpen] = createSignal(false);
  const [narrow, setNarrow] = createSignal(false);
  const [drawerOpen, setDrawerOpen] = createSignal(false);
  // A drawing takes its controls back while it is taken off the page.
  const [drawing, setDrawing] = createSignal<DrawingControls | null>(null, { ownedWrite: true });
  const [storeControls, setStoreControls] = createSignal<StoreControls | null>(null, { ownedWrite: true });

  const failed = (error: unknown) => toast.error(wordsOf(error));
  // One save after the other, so that the last change is the one that stays.
  let saving: Promise<unknown> = Promise.resolve();
  const change = (next: Settings) => {
    setSettings(next);
    saving = saving.then(() => core.saveSettings(next)).catch(failed);
  };

  const answering = createAnswering({
    core,
    failed,
    say: (text) => toast(text),
    taken: () => leaveForm(),
    goesOn: (run) => void openNew(run, null),
  });
  const watching = createWatching({
    core,
    failed,
    heardTry: (news) => trying.hear(news),
    heardQuestions: (questions) => answering.hear(questions),
  });
  const writing = createWriting({ core, failed, lastRun: watching.lastRun });
  const previewing = createPreviewing({ core, failed });
  /**
   * Saves every open file with changes that what starts reads, for an engine reads the disk. Answers with the names of
   * the others that it may read, as far as that isn't known before, or with null if one can't be saved: then nothing
   * starts, and the file is shown.
   */
  const saveUsed = async (of: StartOf): Promise<string[] | null> => {
    const saved = new Set<string>();
    while (true) {
      const names = writing.unsaved().flatMap(({ path }) => (saved.has(path) ? [] : path));
      if (names.length === 0) return [];
      const { used, may_read } = await core.unsavedUsed(of, names).catch(() => ({ used: [], may_read: names }));
      if (used.length === 0) return may_read;
      for (const path of used) {
        if (!(await writing.savePath(path))) {
          // The question about a file that changed on the disk is in the text.
          showTab("write");
          return null;
        }
        saved.add(path);
      }
    }
  };
  const trying = createTrying({
    core,
    failed,
    saveUsed,
    openTexts: () => writing.texts(),
    change: (files) => writing.replaceTexts(files),
  });
  const models = createModels({ core });
  /** The model that the button would run a document with, as far as somebody has pointed at it. */
  const [nextModel, setNextModel] = createSignal<{ document: string; model: RunModel } | null>(null);
  const [leavingRuns, setLeavingRuns] = createSignal<LeavingRuns | null>(null);
  const [leaving, setLeaving] = createSignal<Leaving | null>(null);
  const [newDocumentOpen, setNewDocumentOpen] = createSignal(false);
  const [differenceOpen, setDifferenceOpen] = createSignal(false);

  const own = createOwnThemes({ core, themes, failed });

  const isTryAsking = () => trying.asked() !== null || trying.keepAsked() !== null || trying.modelsOpen();
  /** Whether something is asked that has to be answered before anything else. */
  const asks = () =>
    leaving() !== null ||
    leavingRuns() !== null ||
    answering.forgetting() !== null ||
    differenceOpen() ||
    own.asked() !== null ||
    watching.asked() !== null ||
    isTryAsking();
  const isDialogOpen = () => asks() || paletteOpen() || helpOpen() || newDocumentOpen() || drawerOpen();
  const electricity = createElectricity({ core, failed, isBehind: isDialogOpen });

  /** Goes on at once if all is saved, and asks otherwise. */
  const leave = (files: string[], theme: string | null, go: () => void) => {
    const unsaved = writing.unsaved().filter(({ path }) => files.includes(path));
    if (unsaved.length === 0 && theme === null) go();
    else setLeaving({ files: unsaved.map(({ path }) => path), theme, go });
  };
  /** Leaves the theme that is being changed, which has the whole window while it is. */
  const leaveTheme = (go: () => void) => leave([], own.edited(), go);
  const allFiles = () => writing.open().map(({ path }) => path);
  /** Whether somebody has pressed a key or clicked since this screen was shown, or since they answered a question. */
  let isBusy = false;
  for (const does of ["keydown", "pointerdown"]) document.addEventListener(does, () => void (isBusy = true), true);
  const showTab = (next: Tab) => {
    isBusy = false;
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
      if (!opened) return false;
      if (byHand) showTab("write");
      await writing.openFolder(opened);
      return true;
    } catch (error) {
      failed(error);
      return false;
    }
  };

  const openElsewhere = async (its: string, path: string) => {
    if (await showFolder(core.openRecentFolder(its), true)) await writing.openFile(path);
  };

  const copyText = (text: string, what: string) =>
    void navigator.clipboard.writeText(text).then(() => toast(`Copied ${visible(what)}`), failed);
  const leaveApp = () => void core.leave().catch(failed);
  /** The document that the button runs here: the one that is written, or that of the run that is open. */
  const documentToRun = () => {
    if (screen() === "write") return writing.documentPath();
    const isRunShown = screen() === "flow" || screen() === "store";
    return isRunShown && isOver(watching.run()?.run.status) ? (watching.document()?.file ?? null) : null;
  };
  const openRun = async (id: string) => {
    if (await watching.open(id)) showTab("flow");
  };

  /** The question that is selected on the Runs screen: one of a run that can't be opened. */
  const [lineAsked, setLineAsked] = createSignal<string | null>(null);
  /** The question that somebody put off last. */
  let isLater: string | null = null;
  /** The question that the form on this screen is for. */
  const questionHere = (): string | null => {
    const id = screen() === "flow" ? watching.question() : screen() === "runs" ? lineAsked() : null;
    return id !== null && answering.canShow(id) ? id : null;
  };
  /** Somebody comes to answer, so the form has the keys once it is there. */
  let comesToAnswer = false;
  /** The keys go back from the form to the rest of the screen. */
  const leaveForm = () => {
    isBusy = false;
    const rest = screen() === "flow" ? document.querySelector<HTMLElement>(".run-outline, .drawing-box") : null;
    if (rest) rest.focus({ preventScroll: true });
    else (document.activeElement as HTMLElement | null)?.blur();
  };
  /** Opens a line of the Runs screen: a run, or a question above them. Of some runs nothing but their question is known. */
  const openLine = async (id: string) => {
    const all = answering.questions();
    const line = watching.list()?.lines.find((line) => line.id === id);
    const isOf = (question: string) => question.startsWith(`${id}/`);
    const question = all.find((other) => other.id === id) ?? (line?.can_open ? undefined : all.find(({ id }) => isOf(id)));
    await (question ? goToQuestion(question.id) : openRun(id));
  };
  const goToQuestion = async (id: string) => {
    const line = answering.questions().find((line) => line.id === id);
    if (!line) return;
    isLater = null;
    comesToAnswer = true;
    if (line.run !== null && (await watching.open(line.run))) {
      watching.selectOnceThere(line.run, line.step);
      showTab("flow");
    } else {
      setLineAsked(id);
      watching.selectLine(id);
      showTab("runs");
    }
    // It can be on the page already.
    if (answering.opened()?.id !== id) return;
    comesToAnswer = false;
    answering.enter();
  };

  /** The paused run that is selected here, or open. */
  const pausedHere = (): PausedHere | null => {
    const id = screen() === "runs" ? watching.line() : screen() === "flow" ? (watching.run()?.run.id ?? null) : null;
    if (id === null) return null;
    const isIt = ({ paused, run }: { paused: PausedRun | null; run: string | null }) =>
      paused !== null && (run === id || paused.run_id === id);
    const answered = answering.answered().find((run) => isIt(run) || lineOfAnswered(run) === id) ?? null;
    if (answered) return { runId: answered.paused.run_id, name: answered.run_name, answered };
    const asks = answering.questions().find((line) => isIt(line) || (line.paused !== null && line.id === id));
    return asks ? { runId: asks.paused!.run_id, name: asks.run_name, answered: null } : null;
  };

  /** The settings were opened from the view for trying a step, and lead back to it. */
  let isOverTry = false;
  /** The step that a person means here, as a row of a run: what can be tried, and gone on from. */
  const stepHere = (): { run: string; row: string } | null => {
    if (screen() === "write") {
      const id = writing.selected();
      const last = watching.lastRun();
      const step = allSteps(writing.inspection()?.outline.steps ?? []).find(({ step }) => step.document_path === id)?.step;
      const row = step && lastOf(last, step)?.row;
      return last && row ? { run: last.id, row } : null;
    }
    const run = watching.run()?.run.id;
    const row = screen() === "flow" ? watching.selected()?.row : screen() === "store" ? watching.selectedValue() : null;
    const hasRun = watching.run()?.steps.some(({ id, started }) => id === row && started !== null);
    return run !== undefined && row && hasRun ? { run, row } : null;
  };
  const openNew = async (id: string | null, step: string | null) => {
    if (id === null || !(await watching.openOwn(id))) return;
    showTab("flow");
    // One comes to see what is different now: the value, and what follows from it.
    if (step !== null) watching.selectOnceThere(id, step);
  };

  const [numbers, setNumbers] = createSignal<Numbers>("time");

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
      return screen() === "settings"
        ? "Model and Themes"
        : screen() === "write" && folder()
          ? "Files"
          : screen() === "flow" && watching.document()
            ? "Document"
            : null;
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
    asks,
    /** Whether a dialog is open, other than electricity's own. */
    isDialogOpen,
    /** The runs, and the one that is open. */
    watching,
    engines: () => core.engines(),
    documentToRun,
    /** Saves it first, and what it uses, for what runs are the files. With `always` it shows what will run, also if there is nothing to ask. */
    async runDocument(always = false) {
      const path = documentToRun();
      if (path === null) return;
      // The question about a file that changed on the disk is in the text.
      if (!(await writing.savePath(path))) return showTab("write");
      const unsaved = await saveUsed({ document: path });
      if (unsaved !== null && (await watching.beginRun(path, always, unsaved))) showTab("flow");
    },
    /** Runs what was asked about. Fails with the core's words. */
    async startAsked(inputs: RunInput[], engine: "cof" | null) {
      if (await watching.startAsked(inputs, engine)) showTab("flow");
    },
    openRun,
    openLine,
    /** What the coding agents have, for every list of models. */
    models,
    modelsFor: (of: Parameters<Core["models"]>[0]) => core.models(of),
    /** What the button for running says of the model, once somebody has pointed at it. */
    nextModel: () => (nextModel()?.document === documentToRun() ? (nextModel()?.model ?? null) : null),
    /** Somebody points at the button. It only says less if this fails. */
    async lookAtNextModel() {
      const document = documentToRun();
      const model = document === null ? null : await core.runModel(document).catch(() => null);
      setNextModel(document !== null && model ? { document, model } : null);
    },
    /** From now on a document's runs have this model, or, with null, what the settings say. Fails with the core's words. */
    chooseModel: (document: string, model: NamedModel | null) => core.chooseModel(document, model),
    /** The Studio's own default for its runs, or, with null, that of all of Circuitry. */
    setOwnModel: (model: NamedModel | null) => change({ ...settings(), model }),
    trying,
    answering,
    /** The form of the step that is written, to be tried. */
    previewing,
    questionHere,
    pausedHere,
    /** Goes to where a question can be answered: the step in its run, or the line on the Runs screen. */
    goToQuestion: (id: string) => leaveTheme(() => void goToQuestion(id)),
    /** The question that has waited longest, or the next one if somebody is at that one, or has just put it off. */
    nextQuestion() {
      const all = answering.questions();
      const isInForm = Boolean(document.activeElement?.closest(".form"));
      const later = isInForm ? null : isLater;
      const here = later ?? questionHere();
      const at = all.findIndex(({ id }) => id === here);
      if (at >= 0 && !isInForm && later === null && answering.opened()?.id === here) answering.enter();
      else if (all.length > 0) leaveTheme(() => void goToQuestion(all[(at + 1) % all.length]!.id));
    },
    /** Whether the form that is put on the page now takes the keys. Asking is what uses it up. */
    takesQuestion() {
      const comes = comesToAnswer;
      comesToAnswer = false;
      // One that comes up gets them at once, unless somebody does something else here.
      return comes || !isBusy || (watching.isNewQuestion(questionHere()) && document.activeElement === document.body);
    },
    /** Somebody puts the question off: it stays open. */
    leaveQuestion() {
      isLater = questionHere();
      if (screen() === "runs") setLineAsked(null);
      leaveForm();
    },
    stepHere,
    /** Opens the view for trying the step that is selected here. */
    async tryStep() {
      const here = stepHere();
      if (here && (await trying.open(here.run, here.row))) setScreen("try");
    },
    /** Leaves that view. What was tried stays. */
    backFromTrying: () => setScreen(lastTab()),
    /** Asks how a new run goes on from the step that is selected here. */
    async goOnFromHere() {
      const here = stepHere();
      if (!here) return;
      const value = await core.runValue(here.run, here.row).catch(() => null);
      const name = value?.names.join(" › ") ?? watching.run()?.steps.find(({ id }) => id === here.row)?.name ?? here.row;
      await trying.askGoOn(here.run, here.row, name, value?.value?.text ?? null);
    },
    /** Goes on with the reply of a try. */
    async goOnWithReply(id: string) {
      const step = trying.step()?.step ?? null;
      await openNew(await trying.goOnWithReply(id), step);
    },
    /** Starts what was asked about. Fails with the core's words. */
    async startAskedOver(value?: GoOnWith) {
      const about = trying.asked();
      const isEdited = about?.what === "go-on" || (value !== undefined && value !== "nothing");
      await openNew(await trying.startAsked(value), isEdited && about ? about.step : null);
    },
    /** What the numbers in the Flow's outline are. */
    numbers,
    nextNumbers: () => setNumbers(nextNumbers),
    /** Opens the document of the run that is open, at one of its steps. */
    async showInText(step: StepId) {
      const file = watching.document()?.file;
      if (!file) return;
      showTab("write");
      await writing.openFile(file);
      writing.select(step);
      await writing.enter(step);
    },
    /** Leaves the question before a run, and goes to where the document has the error. */
    async showError(document: string, { span }: Problem) {
      watching.dontRun();
      showTab("write");
      await writing.openAt(document, span?.start);
    },
    /** Goes to a step of the open run in the Flow, or to the question of a loop. */
    showInFlow(step: StepId) {
      watching.select(step);
      showTab("flow");
    },
    /** Copies the value that is selected in the Store. */
    copyValue() {
      const value = watching.value();
      if (value?.value) copyText(value.value.text, value.names.join(" › "));
    },
    /** A picture that a value of the open run names, as a `data:` address. */
    runImage: (run: string, id: string, which: number) => core.runImage(run, id, which),
    storeControls,
    setStoreControls,
    /** A link in what a model wrote, by a click on it. */
    openLink: (url: string) => void core.openLink(url).catch(failed),
    copyText,
    /** How another step names what is selected: `{{prime.review.value}}`. */
    async copyReference() {
      const run = watching.run()?.run.id;
      const id = screen() === "store" ? watching.selectedValue() : (watching.selected()?.row ?? null);
      if (run === undefined || id === null) return;
      const reference = await core.runValue(run, id).then((value) => value?.reference, failed);
      if (reference) copyText(reference, reference);
      else toast("Another step can’t read this one");
    },
    async openRunFiles() {
      const id = await core.chooseRun().catch(failed);
      if (typeof id === "string") await openRun(id);
    },
    /** The runs that go while the app quits. */
    leavingRuns,
    stayWithRuns: () => setLeavingRuns(null),
    /** Quits. One that couldn't be stopped is asked about again: the second time it ends at once. */
    async leaveRuns(how: "going" | "stop") {
      const { runs, tries } = leavingRuns() ?? { runs: [], tries: [] };
      setLeavingRuns(null);
      if (how === "stop") {
        const problems = new Map<string, string>();
        const refused = (id: string) => (error: unknown) => problems.set(id, wordsOf(error));
        const stopping = [
          ...runs.map((id) => core.stopRun(id).catch(refused(id))),
          ...tries.map((id) => core.stopTry(id).catch(refused(id))),
        ];
        await Promise.all(stopping);
        // One that ended meanwhile can't be stopped either.
        const stillGoing = async (ask: () => Promise<string[]>, all: string[]) =>
          problems.size === 0 ? [] : (await ask().catch(() => all)).filter((id) => problems.has(id));
        const left = {
          runs: await stillGoing(() => core.goingRuns(), runs),
          tries: await stillGoing(() => core.goingTries(), tries),
        };
        const all = [...left.runs, ...left.tries];
        if (all.length > 0) {
          const problem = [...new Set(all.map((id) => problems.get(id)))].join("\n");
          return void setLeavingRuns({ ...left, problem });
        }
      }
      leaveApp();
    },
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
    leaveWindow: (runs: string[], tries: string[]) =>
      leave(allFiles(), own.edited(), () =>
        runs.length + tries.length > 0 ? setLeavingRuns({ runs, tries, problem: null }) : leaveApp(),
      ),
    closeFile: (path: string) => leave([path], null, () => writing.close(path)),
    newDocumentOpen,
    setNewDocumentOpen,
    newDocument: () =>
      leaveTheme(() => {
        showTab("write");
        // The screen first, with its Run button: a dialog that opens in the same update as a button is put
        // on the page can be shown again and again, without end (UI SDK 0.1.0-beta.20).
        flush();
        setNewDocumentOpen(true);
      }),
    differenceOpen,
    setDifferenceOpen,
    openSettings() {
      isOverTry = screen() === "try";
      setScreen("settings");
      // In a narrow window the list of themes is in the drawer, and it's what one comes for.
      setDrawerOpen(narrow());
    },
    closeSettings() {
      const close = () => {
        setPreviewed(null);
        setDrawerOpen(false);
        setScreen(isOverTry ? "try" : lastTab());
      };
      leaveTheme(close);
    },
    /** Opens the folder of the last time, once the page is there. */
    openLastFolder: () => showFolder(core.openLastFolder(), false),
    openFolder: () => leave(allFiles(), own.edited(), () => void showFolder(core.chooseFolder(), true)),
    openRecentFolder: (path: string) => leave(allFiles(), own.edited(), () => void showFolder(core.openRecentFolder(path), true)),
    /** The other folders that were opened lately. */
    recentFolders: () => recent().filter((path) => path !== folder()?.path),
    /** The documents opened lately, of any folder. */
    recentDocuments,
    lookAtRecentDocuments: () => void core.recentDocuments().then(setRecentDocuments, failed),
    async openRecentDocument({ folder: its, path }: RecentDocument) {
      if (its !== folder()?.path) return leave(allFiles(), own.edited(), () => void openElsewhere(its, path));
      showTab("write");
      await writing.openFile(path);
    },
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
