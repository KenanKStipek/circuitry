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
  recentDocuments: () => commands.recentDocuments(),
  async rememberDocument(path) {
    await commands.rememberDocument(path);
  },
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
    await events.leaveAsked.listen((event) => asked(event.payload.runs, event.payload.tries));
  },
  async leave() {
    await commands.leave();
  },
  async pageReady() {
    await commands.pageReady();
  },
  async openLink(url) {
    await commands.openLink(url);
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
  unsavedUsed: (of, names) => commands.unsavedUsed(of, names),
  beforeRun: (document) => commands.beforeRun(document),
  startRun: (document, inputs, options) => commands.startRun(document, inputs, options),
  async stopRun(id) {
    await commands.stopRun(id);
  },
  goingRuns: () => commands.goingRuns(),
  goingTries: () => commands.goingTries(),
  async dismissRun(id) {
    await commands.dismissRun(id);
  },
  lastRun: (document) => commands.lastRun(document),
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
  runDocument: (run) => commands.runDocument(run),
  runStep: (run, id) => commands.runStep(run, id),
  runValues: (run, search) => commands.runValues(run, search),
  runValue: (run, id) => commands.runValue(run, id),
  runImage: (run, id, which) => commands.runImage(run, id, which),
  beforeGoOn: (run, step, value) => commands.beforeGoOn(run, step, value),
  goOn: (run, step, value, options) => commands.goOn(run, step, value, options),
  earlierLine: (run) => commands.earlierLine(run),
  tryStepOf: (run, step) => commands.tryStepOf(run, step),
  models: (of) => commands.models(of && "run" in of ? of.run : null, of && "document" in of ? of.document : null),
  agentModels: (again) => commands.agentModels(again),
  runModel: (document) => commands.runModel(document),
  chooseModel: (document, model) => commands.chooseModel(document, model),
  beforeTry: (run, step, changed) => commands.beforeTry(run, step, changed),
  tryStep: (run, step, changed, options) => commands.tryStep(run, step, changed, options),
  tries: (run) => commands.tries(run),
  async stopTry(id) {
    await commands.stopTry(id);
  },
  async closeTry(id) {
    await commands.closeTry(id);
  },
  keep: (run, step, changed, open) => commands.keep(run, step, changed, open),
  questions: () => commands.questions(),
  question: (id) => commands.question(id),
  writeAnswer: (id, draft) => commands.writeAnswer(id, draft),
  async putOff(id) {
    await commands.putOff(id);
  },
  answer: (id, draft) => commands.answer(id, draft),
  goOnWith: (runId) => commands.goOnWith(runId),
  async forgetRun(runId) {
    await commands.forgetRun(runId);
  },
  whatBecameOf: (id) => commands.whatBecameOf(id),
  choosePath: (question, folder) => commands.choosePath(question, folder),
  previewForm: (path, text, step, draft) => commands.previewForm(path, text, step, draft),
  async onRunNews(hear) {
    await events.runNews.listen((event) => hear(event.payload));
  },
};
