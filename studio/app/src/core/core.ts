import type {
  AppInfo_Serialize,
  Changes_Serialize,
  Engines_Serialize,
  MenuCommand_Deserialize,
  RunChange_Serialize,
  RunInput,
  RunLine_Serialize,
  RunList_Serialize,
  RunListChange_Serialize,
  RunNews_Serialize,
  RunOptions_Serialize,
  RunView_Serialize,
  Settings_Serialize,
  StepDetail_Serialize,
  Theme,
  ValueDetail_Serialize,
  Values_Serialize,
} from "./bindings";

export type { Colors, MenuPlace, Platform, RunInput, RunStatus, StepStatus, Theme } from "./bindings";
export type AppInfo = AppInfo_Serialize;
export type MenuCommand = MenuCommand_Deserialize;
export type Settings = Settings_Serialize;
export type Engines = Engines_Serialize;
export type RunOptions = RunOptions_Serialize;
export type RunNews = RunNews_Serialize;
export type RunView = RunView_Serialize;
export type RunChange = RunChange_Serialize;
export type RunList = RunList_Serialize;
export type RunListChange = RunListChange_Serialize;
export type RunLine = RunLine_Serialize;
export type Changes<T> = Changes_Serialize<T>;
export type StepDetail = StepDetail_Serialize;
export type Values = Values_Serialize;
export type ValueDetail = ValueDetail_Serialize;

/** Everything the page asks of the app around it. It never reads a file or starts a process itself. */
export interface Core {
  themes(): Promise<Theme[]>;
  settings(): Promise<Settings>;
  saveSettings(settings: Settings): Promise<void>;
  appInfo(): Promise<AppInfo>;
  /** Asks for a folder with the system's dialog. Answers with its short path, or null for "never mind". */
  chooseFolder(): Promise<string | null>;
  /** Makes the native menu, and hears which of its commands is chosen. */
  setMenu(commands: MenuCommand[], onChosen: (id: string) => void): Promise<void>;
  /** The page is drawn and can be used. */
  pageReady(): Promise<void>;
  /** Which engines there are. It takes a moment. */
  engines(): Promise<Engines>;
  /** Asks for the electricity to use, with the system's dialog. Answers with null for "never mind". */
  chooseElectricity(): Promise<Engines | null>;
  /** Starts a run of a document of the open folder, by its path in it. Answers with the run's id. */
  startRun(document: string, inputs: RunInput[], options: RunOptions): Promise<string>;
  /** Asks a run that the Studio started to stop. The second time it ends at once. */
  stopRun(id: string): Promise<void>;
  /** While the list of runs is shown, the news tell it, and then what changes in it. */
  showRuns(shown: boolean): Promise<void>;
  /** Opens a run: the news tell it, and then what changes in it, until another one is opened or it is closed. */
  openRun(id: string): Promise<void>;
  closeRun(): Promise<void>;
  /** Asks for the files of a run with the system's dialog. Answers with the id to open it by, or null for "never mind". */
  chooseRun(): Promise<string | null>;
  /** All of one step of the open run, or null if it isn't there. */
  runStep(run: string, id: string): Promise<StepDetail | null>;
  /** Everything the open run has written, each value in a line. */
  runValues(run: string): Promise<Values>;
  /** One of them, whole. */
  runValue(run: string, id: string): Promise<ValueDetail | null>;
  /** Hears of the open run and of the list, in the order in which it happened. `run-changes.ts` applies what changed. */
  onRunNews(hear: (news: RunNews) => void): Promise<void>;
}
