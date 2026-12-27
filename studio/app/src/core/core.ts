import type {
  AppInfo as BoundAppInfo,
  Condition_Serialize,
  Example,
  FileText,
  Inspection_Serialize,
  Key_Serialize,
  Look_Serialize,
  MenuCommand_Deserialize,
  OpenedFolder_Serialize,
  OpenFile,
  Outline_Serialize,
  Settings_Serialize,
  Step_Serialize,
  Theme,
  Version,
  Written_Serialize,
} from "./bindings";

export type {
  Branch,
  Colors,
  Example,
  FileKind,
  FileText,
  Folder_Serialize as Folder,
  Limit,
  MenuPlace,
  OpenFile,
  Platform,
  ProjectFile,
  Theme,
  Version,
} from "./bindings";
export type AppInfo = BoundAppInfo;
export type MenuCommand = MenuCommand_Deserialize;
export type Settings = Settings_Serialize;
export type Inspection = Inspection_Serialize;
export type Outline = Outline_Serialize;
export type Step = Step_Serialize;
export type Condition = Condition_Serialize;
export type OpenedFolder = OpenedFolder_Serialize;
export type Look = Look_Serialize;
export type Written = Written_Serialize;
/** The keys of the document (`document`), of each type of step (`loop`), and of what is in them (`loop.while`). */
export type Vocabulary = Record<string, Key_Serialize[]>;

/** Everything the page asks of the app around it. It never reads a file or starts a process itself. */
export interface Core {
  themes(): Promise<Theme[]>;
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
  /** The window should close, or the app quit, while something isn't saved. */
  onLeave(asked: () => void): Promise<void>;
  /** Goes on with what `onLeave` told of, without asking again. */
  leave(): Promise<void>;
  /** The page is drawn and can be used. */
  pageReady(): Promise<void>;
}
