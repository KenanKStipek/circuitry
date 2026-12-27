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
  openLastFolder: () => commands.openLastFolder(),
  recentFolders: () => commands.recentFolders(),
  openRecentFolder: (path) => commands.openRecentFolder(path),
  look: (open) => commands.look(open),
  readFile: (path) => commands.readFile(path),
  writeFile: (path, text, seen) => commands.writeFile(path, text, seen),
  createDocument: (path, example) => commands.createDocument(path, example),
  documentExamples: () => commands.documentExamples(),
  vocabulary: () => commands.vocabulary(),
  checkDocument: (path, text) => commands.checkDocument(path, text),
  inspect: (path, text) => commands.inspect(path, text),
  async setMenu(menu, onChosen) {
    await events.menuChosen.listen((event) => onChosen(event.payload.id));
    await commands.setMenu(menu);
  },
  async setUnsaved(unsaved) {
    await commands.setUnsaved(unsaved);
  },
  async onLeave(asked) {
    await events.leaveAsked.listen(() => asked());
  },
  async leave() {
    await commands.leave();
  },
  async pageReady() {
    await commands.pageReady();
  },
  lookAtThemes: () => commands.lookAtThemes(),
  drawTheme: (draft) => commands.drawTheme(draft),
  createTheme: (draft) => commands.createTheme(draft),
  saveTheme: (draft, seen) => commands.saveTheme(draft, seen),
  renameTheme: (name, to) => commands.renameTheme(name, to),
  deleteTheme: (name) => commands.deleteTheme(name),
  engines: () => commands.engines(),
  chooseElectricity: () => commands.chooseElectricity(),
  lookForElectricity: () => commands.lookForElectricity(),
  replaceElectricity: (asked, replace) => commands.replaceElectricity(asked, replace),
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
