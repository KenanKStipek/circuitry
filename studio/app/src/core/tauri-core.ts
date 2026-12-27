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
  async setMenu(menu, onChosen) {
    await events.menuChosen.listen((event) => onChosen(event.payload.id));
    await commands.setMenu(menu);
  },
  async pageReady() {
    await commands.pageReady();
  },
  engines: () => commands.engines(),
  chooseElectricity: () => commands.chooseElectricity(),
  startRun: (document, inputs, options) => commands.startRun(document, inputs, options),
  async stopRun(id) {
    await commands.stopRun(id);
  },
  async showRuns(shown) {
    await commands.showRuns(shown);
  },
  async openRun(id) {
    await commands.openRun(id);
  },
  async closeRun() {
    await commands.closeRun();
  },
  chooseRun: () => commands.chooseRun(),
  runStep: (run, id) => commands.runStep(run, id),
  runValues: (run) => commands.runValues(run),
  runValue: (run, id) => commands.runValue(run, id),
  async onRunNews(hear) {
    await events.runNews.listen((event) => hear(event.payload));
  },
};
