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
};
