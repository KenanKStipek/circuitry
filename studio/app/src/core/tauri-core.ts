import { commands, events } from "./bindings";
import type { Core } from "./core";

/** The app itself, over Tauri's commands. */
export const tauriCore: Core = {
  themes: () => commands.themes(),
  settings: () => commands.settings(),
  async saveSettings(settings) {
    await commands.saveSettings(settings);
  },
  appInfo: () => commands.appInfo(),
  chooseFolder: () => commands.chooseFolder(),
  inspect: (text) => commands.inspect(text),
  async setMenu(menu, onChosen) {
    await events.menuChosen.listen((event) => onChosen(event.payload.id));
    await commands.setMenu(menu);
  },
  async pageReady() {
    await commands.pageReady();
  },
};
