import type {
  AppInfo_Serialize,
  Condition_Serialize,
  Inspection_Serialize,
  MenuCommand_Deserialize,
  Outline_Serialize,
  Settings_Serialize,
  Step_Serialize,
  Theme,
} from "./bindings";

export type { Branch, Colors, Limit, MenuPlace, Platform, Theme } from "./bindings";
export type AppInfo = AppInfo_Serialize;
export type MenuCommand = MenuCommand_Deserialize;
export type Settings = Settings_Serialize;
export type Inspection = Inspection_Serialize;
export type Outline = Outline_Serialize;
export type Step = Step_Serialize;
export type Condition = Condition_Serialize;

/** Everything the page asks of the app around it. It never reads a file or starts a process itself. */
export interface Core {
  themes(): Promise<Theme[]>;
  settings(): Promise<Settings>;
  saveSettings(settings: Settings): Promise<void>;
  appInfo(): Promise<AppInfo>;
  /** Asks for a folder with the system's dialog. Answers with its short path, or null for "never mind". */
  chooseFolder(): Promise<string | null>;
  /** What is in a document's text: its steps, inputs and problems. */
  inspect(text: string): Promise<Inspection>;
  /** Makes the native menu, and hears which of its commands is chosen. */
  setMenu(commands: MenuCommand[], onChosen: (id: string) => void): Promise<void>;
  /** The page is drawn and can be used. */
  pageReady(): Promise<void>;
}
