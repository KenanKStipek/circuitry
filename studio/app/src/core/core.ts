import type {
  AppInfo as BoundAppInfo,
  BeforeRun_Serialize,
  BeforeStart_Serialize,
  Changes_Serialize,
  Condition_Serialize,
  DraftTheme,
  DrawnTheme_Serialize,
  EarlierLine_Serialize,
  ElectricityReport_Serialize,
  Engines_Serialize,
  Example,
  FileText,
  GoOnWith,
  Inspection_Serialize,
  Keep,
  Key_Serialize,
  LastRun_Serialize,
  Look_Serialize,
  MenuCommand_Deserialize,
  ModelGroup_Serialize,
  ModelList_Serialize,
  NamedModel,
  OlderElectricity,
  OpenedFolder_Serialize,
  OpenFile,
  OpenText,
  Outline_Serialize,
  RecentDocument,
  RunChange_Serialize,
  RunDocument_Serialize,
  RunInput,
  RunLine_Serialize,
  RunList_Serialize,
  RunListChange_Serialize,
  RunModel_Serialize,
  ChosenModel_Serialize,
  RunNews_Serialize,
  RunOptions_Serialize,
  RunView_Serialize,
  StartOf_Serialize,
  UnsavedUsed,
  SavedTheme_Serialize,
  Settings_Serialize,
  Step_Serialize,
  StepDetail_Serialize,
  StepRow_Serialize,
  Theme_Serialize,
  Themes_Serialize,
  TryReply_Serialize,
  TryStep_Serialize,
  TryView_Serialize,
  TryWith_Serialize,
  ValueDetail_Serialize,
  Values_Serialize,
  Version,
  Written_Serialize,
  AnswerSent_Serialize,
  Became,
  FieldDraft_Serialize,
  Form_Serialize,
  FormField_Serialize,
  FormOption_Serialize,
  FormPreview_Serialize,
  LookedAt_Serialize,
  OpenedQuestion_Serialize,
  Problem_Serialize,
  QuestionLine_Serialize,
  Questions_Serialize,
} from "./bindings";

export type {
  Setting,
  Branch,
  Colors,
  DraftTheme,
  Example,
  FileKind,
  FileText,
  Folder_Serialize as Folder,
  GoOnWith,
  Keep,
  Limit,
  MenuPlace,
  ModelChoice,
  NamedModel,
  OlderElectricity,
  OnlyInCof,
  OpenFile,
  OpenText,
  Platform,
  Position,
  ProjectFile,
  RecentDocument,
  RunInput,
  RunStatus,
  StartNote,
  StepStatus,
  TryStatus,
  Version,
} from "./bindings";
export type AppInfo = BoundAppInfo;
export type MenuCommand = MenuCommand_Deserialize;
export type Settings = Settings_Serialize;
export type Theme = Theme_Serialize;
export type Themes = Themes_Serialize;
export type DrawnTheme = DrawnTheme_Serialize;
export type SavedTheme = SavedTheme_Serialize;
export type Inspection = Inspection_Serialize;
export type Problem = Problem_Serialize;
export type Outline = Outline_Serialize;
export type Step = Step_Serialize;
export type Condition = Condition_Serialize;
export type OpenedFolder = OpenedFolder_Serialize;
export type Look = Look_Serialize;
export type Written = Written_Serialize;
export type Engines = Engines_Serialize;
export type ElectricityReport = ElectricityReport_Serialize;
export type RunOptions = RunOptions_Serialize;
/** The model that a run has, for the steps that don't name one, and where that comes from. */
export type RunModel = RunModel_Serialize;
/** The same once one was chosen, and why electricity can't run the document with it. */
export type ChosenModel = ChosenModel_Serialize;
/** The models to choose from, without those of the coding agents. */
export type ModelList = ModelList_Serialize;
export type ModelGroup = ModelGroup_Serialize;
/** What there is to say and to ask before a document runs. */
export type BeforeRun = BeforeRun_Serialize;
/** The same before a run starts from a step of an earlier one, and before a try. */
export type BeforeStart = BeforeStart_Serialize;
/** The run that another one goes on in, for the timeline of that. */
export type EarlierLine = EarlierLine_Serialize;
/** A step of a run, with its prompt and what it read, and what came of it. */
export type TryStep = TryStep_Serialize;
/** What came of the step, in the run or in a try. */
export type TryReply = TryReply_Serialize;
/** What is different in a try. */
export type TryWith = TryWith_Serialize;
export type TryView = TryView_Serialize;
/** The document that a run is of, as it was then, and its path in the open folder. */
export type RunDocument = RunDocument_Serialize;
/** What each step did in the latest run of a document. */
export type LastRun = LastRun_Serialize;
/** The questions to a person that wait on this computer, the oldest first. */
export type Questions = Questions_Serialize;
export type QuestionLine = QuestionLine_Serialize;
/** A run that isn't there any more: an answer starts it again. */
export type PausedRun = NonNullable<QuestionLine["paused"]>;
/** One that has all its answers, and only has to be started. */
export type PausedRun = AnsweredRun["paused"];
export type AnsweredRun = Questions["answered"][number];
/** The form of a question, as it is shown. */
export type Form = Form_Serialize;
export type FormField = FormField_Serialize;
export type FormOption = FormOption_Serialize;
/** What somebody has put into one field so far. */
export type FieldDraft = FieldDraft_Serialize;
/** What is asked now, and what is wrong with the draft. */
export type LookedAt = LookedAt_Serialize;
export type OpenedQuestion = OpenedQuestion_Serialize;
export type AnswerSent = AnswerSent_Serialize;
/** The form of a step that somebody writes. */
export type FormPreview = FormPreview_Serialize;
/** A form as it is recorded for the tests. `when` is only for what stands in for the core. */
export interface RecordedForm extends Pick<OpenedQuestion, "form" | "draft" | "looked"> {
  name: string;
  when: (string | null)[];
}
export type { Became, UnsavedUsed };
/** What is about to start: a document, a new run from a step of an earlier one, or a try. */
export type StartOf = StartOf_Serialize;
export type RunNews = RunNews_Serialize;
export type RunView = RunView_Serialize;
export type RunChange = RunChange_Serialize;
export type RunList = RunList_Serialize;
export type RunListChange = RunListChange_Serialize;
export type RunLine = RunLine_Serialize;
export type Changes<T> = Changes_Serialize<T>;
export type StepRow = StepRow_Serialize;
export type StepDetail = StepDetail_Serialize;
export type ValueRow = Values["rows"][number];
export type Values = Values_Serialize;
export type ValueDetail = ValueDetail_Serialize;
/** The keys of the document (`document`), of each type of step (`loop`), and of what is in them (`loop.while`). */
export type Vocabulary = Record<string, Key_Serialize[]>;

/** Everything the page asks of the app around it. It never reads a file or starts a process itself. */
export interface Core {
  /** osi's themes and the person's own, whose files osi reads too. */
  themes(): Promise<Themes>;
  settings(): Promise<Settings>;
  saveSettings(settings: Settings): Promise<void>;
  appInfo(): Promise<AppInfo>;
  /** Asks for a folder with the system's dialog and opens it. Answers with null for "never mind". */
  chooseFolder(): Promise<OpenedFolder | null>;
  /** Opens the folder of the last time again, if there is one. */
  openLastFolder(): Promise<OpenedFolder | null>;
  /** The short paths of the folders opened lately, the last one first. */
  recentFolders(): Promise<string[]>;
  openRecentFolder(path: string): Promise<OpenedFolder>;
  /** The documents opened lately, the last one first, each in one of `recentFolders`. */
  recentDocuments(): Promise<RecentDocument[]>;
  /** Somebody opened a document of the open folder. */
  rememberDocument(path: string): Promise<void>;
  /** What changed on the disk since the last look: in the folder, and in the files that are open. */
  look(open: OpenFile[]): Promise<Look>;
  readFile(path: string): Promise<FileText>;
  /** Writes only over what was `seen`, or, with null, where no file is. Says what is there otherwise. */
  writeFile(path: string, text: string, seen: Version | null): Promise<Written>;
  /** Makes a new document, empty or from an example. Answers with its path. */
  createDocument(path: string, example: string | null): Promise<string>;
  documentExamples(): Promise<Example[]>;
  vocabulary(): Promise<Vocabulary>;
  /** What `inspect` says, and what needs the disk: the files that the document names. */
  checkDocument(path: string, text: string): Promise<Inspection>;
  /** What is in the text of the document `path`: its steps, inputs and problems. */
  inspect(path: string, text: string): Promise<Inspection>;
  /** Makes the native menu, and hears which of its commands is chosen. */
  setMenu(commands: MenuCommand[], onChosen: (id: string) => void): Promise<void>;
  /** Whether something isn't saved. While that is so, closing the window or quitting asks the page first. */
  setUnsaved(unsaved: boolean): Promise<void>;
  /** The window should close, or the app quit, while something isn't saved or, when it quits, while these go. */
  onLeave(asked: (runs: string[], tries: string[]) => void): Promise<void>;
  /** Goes on with what `onLeave` told of, without asking again. */
  leave(): Promise<void>;
  /** The page is drawn and can be used. */
  pageReady(): Promise<void>;
  /** Opens a web address (`http` or `https`, nothing else) in the system's browser. */
  openLink(url: string): Promise<void>;
  /** The themes, if a file of them changed since the page got them, and null otherwise. */
  lookAtThemes(): Promise<Themes | null>;
  /** How a theme of the person's own looks while it's being changed. */
  drawTheme(draft: DraftTheme): Promise<DrawnTheme>;
  /** Makes a new theme. It fails with a sentence about its name. */
  createTheme(draft: DraftTheme): Promise<Themes>;
  /** Writes only over what was `seen`, or, with null, where no file is. */
  saveTheme(draft: DraftTheme, seen: Version | null): Promise<SavedTheme>;
  renameTheme(name: string, to: string): Promise<Themes>;
  /** Moves the theme's file to the system's trash. */
  deleteTheme(name: string): Promise<Themes>;
  /** Which engines there are. It takes a moment. */
  engines(): Promise<Engines>;
  /** Asks for the electricity to use, with the system's dialog. Answers with null for "never mind". */
  chooseElectricity(): Promise<Engines | null>;
  /** Looks for electricity at the start. Where there is none, the app puts its own in place. */
  lookForElectricity(): Promise<ElectricityReport>;
  /** Whether the app's own replaces the older one that the report `asked` about. */
  replaceElectricity(asked: OlderElectricity, replace: boolean): Promise<ElectricityReport>;
  /**
   * Which of the open folder's files `names`, which aren't saved, are read by what starts. Where one of them is a
   * document, only that is told: what else is read is known once it is saved.
   */
  unsavedUsed(of: StartOf, names: string[]): Promise<UnsavedUsed>;
  /** What a document of the open folder needs and takes. Nothing of it is run. */
  beforeRun(document: string): Promise<BeforeRun>;
  /**
   * Starts a run of a document of the open folder, by its path in it. Answers with the run's id. One
   * that needs more than a model is refused until somebody said yes (`allow`) to what `beforeRun` told (`asks`).
   */
  startRun(document: string, inputs: RunInput[], options: RunOptions): Promise<string>;
  /** Asks a run that the Studio started to stop. The second time it ends at once. */
  stopRun(id: string): Promise<void>;
  /** The runs that the Studio started and that go. */
  goingRuns(): Promise<string[]>;
  goingTries(): Promise<string[]>;
  /** Takes a finished run out of the list. */
  dismissRun(id: string): Promise<void>;
  /** What each step of a document of the open folder did in the latest run of it. */
  lastRun(document: string): Promise<LastRun | null>;
  /** While the list of runs is shown, the news tell it, and then what changes in it. */
  showRuns(shown: boolean): Promise<void>;
  /** Opens a run: the news tell it, and then what changes in it, until another one is opened or it is closed. */
  openRun(id: string): Promise<void>;
  closeRun(): Promise<void>;
  /** Asks for the files of a run with the system's dialog. Answers with the id to open it by, or null for "never mind". */
  chooseRun(): Promise<string | null>;
  /** The document of the open run, or null if its text is gone. */
  runDocument(run: string): Promise<RunDocument | null>;
  /** All of one step of the open run, or null if it isn't there. */
  runStep(run: string, id: string): Promise<StepDetail | null>;
  /** Everything the open run has written, each value in a line, or only what has the text `search` in it. */
  runValues(run: string, search: string | null): Promise<Values>;
  /** One of them, whole. */
  runValue(run: string, id: string): Promise<ValueDetail | null>;
  /** One of the `images` that a value names, as a `data:` address, or null if it is gone. */
  runImage(run: string, id: string, which: number): Promise<string | null>;
  /** What there is to say and to ask before a new run goes on from a row of an earlier one. Nothing of it is run. */
  beforeGoOn(run: string, step: string, value: GoOnWith): Promise<BeforeStart>;
  /**
   * Starts a new run from a row of an earlier one, which stays as it is. Answers with the new run's id. It is
   * refused until somebody said yes (`allow`) to what `beforeGoOn` told (`asks`).
   */
  goOn(run: string, step: string, value: GoOnWith, options: RunOptions): Promise<string>;
  /** The timeline of the run that the open one goes on in, up to where the two part, or null if that is gone. */
  earlierLine(run: string): Promise<EarlierLine | null>;
  /** What there is to try at a row of a run. */
  tryStepOf(run: string, step: string): Promise<TryStep>;
  /**
   * The models to choose from: for a try in a run, for the runs of a document, or, with null, for the Studio's own
   * default. Those on this computer come first. It takes a moment.
   */
  models(of: { run: string } | { document: string } | null): Promise<ModelList>;
  /** What the coding agents on this computer have. They are asked once, which takes seconds, or `again`. */
  agentModels(again: boolean): Promise<ModelGroup[]>;
  /** The model that a run of a document of the open folder would have now. */
  runModel(document: string): Promise<RunModel>;
  /** From now on the runs of a document have this model, or, with null, what the settings say. Answers with what the next run has. */
  chooseModel(document: string, model: NamedModel | null): Promise<ChosenModel>;
  beforeTry(run: string, step: string, changed: TryWith): Promise<BeforeStart>;
  /** Runs only this step, and the question after it. Answers with the try's id, and the news tell how it goes. */
  tryStep(run: string, step: string, changed: TryWith, options: RunOptions): Promise<string>;
  /** The tries of a run that nobody has closed, the first one first. */
  tries(run: string): Promise<TryView[]>;
  /** Asks a try to stop. The second time it ends at once. */
  stopTry(id: string): Promise<void>;
  /** Deletes a try. One that goes is stopped first. */
  closeTry(id: string): Promise<void>;
  /** The files with what was tried in them, for the editors: `open` is what these have now. Nothing is written. */
  keep(run: string, step: string, changed: TryWith, open: OpenText[]): Promise<Keep>;
  /** Every question that is open, whoever started its run. The news tell what is new. */
  questions(): Promise<Questions>;
  /** One of them with its form, and what somebody has begun to write into it. */
  question(id: string): Promise<OpenedQuestion>;
  /** Keeps what somebody writes, lets the countdown stand meanwhile, and says what is asked and what is wrong. */
  writeAnswer(id: string, draft: FieldDraft[]): Promise<LookedAt>;
  /** The countdown goes on. */
  putOff(id: string): Promise<void>;
  /** Answers it, and waits until the run has looked at the answer. A paused run is started again. */
  answer(id: string, draft: FieldDraft[]): Promise<AnswerSent>;
  /**
   * Starts a paused run again that has all its answers, by the engine's id of it. Answers with the id of the new run,
   * once that has begun. If it doesn't begin, nothing has changed.
   */
  goOnWith(runId: string): Promise<string>;
  /** Removes a paused run with its questions, by the engine's id of it: nobody goes on with it any more. */
  forgetRun(runId: string): Promise<void>;
  /** Why it isn't open any more. */
  whatBecameOf(id: string): Promise<Became>;
  /** Asks for a file or a folder with the system's dialog, as an answer. Answers with null for "never mind". */
  choosePath(question: string, folder: boolean): Promise<string | null>;
  /** The form of a step (`effects[1]`) in the text of a document, with what is tried in it. Null if it asks nothing. */
  previewForm(path: string, text: string, step: string, draft: FieldDraft[] | null): Promise<FormPreview | null>;
  /**
   * Hears of the open run, of the list, of the tries and of the questions, in the order in which it happened. `run-changes.ts` applies
   * what changed. A try is always told whole, and so are the questions.
   */
  onRunNews(hear: (news: RunNews) => void): Promise<void>;
}
