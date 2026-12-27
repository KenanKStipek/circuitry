import { openSearchPanel } from "@codemirror/search";
import { EditorSelection, Transaction, type EditorState, type Text, type TransactionSpec } from "@codemirror/state";
import { EditorView } from "@codemirror/view";
import { createSignal } from "solid-js";
import type { Core, FileKind, FileText, Folder, Inspection, OpenedFolder, Version, Vocabulary } from "../core/core";
import type { StepId } from "../drawing/overlay";
import { applyFix, fixHere, foundIn, nextProblem, selectStep, setInspection } from "./found";
import { editorFor, noFile, readAt } from "./editor";
import { changeBetween, placeOf } from "./places";
import { allSteps, withoutPlaces, withUsedSteps } from "./steps";

/** After this long without a key the text is read, and after this long it is checked with what is on the disk. */
export const INSPECT_AFTER_MS = 120;
export const CHECK_AFTER_MS = 1000;
/** How often the disk is looked at while the window has the focus. */
export const LOOK_EVERY_MS = 1000;

/** What the page shows of a file that is open. */
export type OpenText = {
  path: string;
  kind: FileKind;
  /** It has changes that aren't saved. */
  edited: boolean;
  /** Something else is on the disk than what was read, and there are changes here too. */
  disk: "same" | "changed" | "gone";
};

type OpenFile = {
  path: string;
  kind: FileKind;
  state: EditorState;
  saved: Text;
  version: Version;
  /** What is on the disk now, if it isn't what was read. */
  disk: { now: FileText | null } | null;
  saving: Promise<boolean> | null;
  inspection: Inspection | null;
  /** The last full check, and the text that it was of. */
  checked: { inspection: Inspection; doc: Text } | null;
  scroll: ReturnType<EditorView["scrollSnapshot"]> | null;
};

export type Counts = { errors: number; warnings: number };

export type WritingStart = { core: Core; failed: (error: unknown) => void };

const same = { equals: (a: unknown, b: unknown) => JSON.stringify(a) === JSON.stringify(b) };

/** The files that are open for writing, and what is known of the document among them. */
export function createWriting({ core, failed }: WritingStart) {
  // The files themselves are plain values. The signals below are what the page shows of them.
  let files: OpenFile[] = [];
  let shown: OpenFile | null = null;
  /** The document in the outline and the drawing: the one shown last. */
  let document: OpenFile | null = null;
  let view: EditorView | null = null;
  let words: Vocabulary = {};
  let outlined = "";

  const [folder, setFolder] = createSignal<Folder | null>(null);
  const [open, setOpen] = createSignal<OpenText[]>([], same);
  const [active, setActive] = createSignal<string | null>(null);
  const [documentPath, setDocumentPath] = createSignal<string | null>(null);
  const [inspection, setInspected] = createSignal<Inspection | null>(null);
  const [counts, setCounts] = createSignal<Counts>({ errors: 0, warnings: 0 }, same);
  const [selected, setSelected] = createSignal<StepId | null>(null);
  const [canFix, setCanFix] = createSignal(false);
  const [canGoTo, setCanGoTo] = createSignal(false);

  const isEdited = (file: OpenFile) => !file.state.doc.eq(file.saved);
  const fileAt = (path: string | null) => files.find((file) => file.path === path);

  const publish = () => {
    setOpen(
      files.map((file) => ({
        path: file.path,
        kind: file.kind,
        edited: isEdited(file),
        disk: file.disk ? (file.disk.now ? "changed" : "gone") : "same",
      })),
    );
    setActive(shown?.path ?? null);
    setDocumentPath(document?.path ?? null);
    setCanFix(shown !== null && fixHere(shown.state) !== undefined);
    setCanGoTo(shown !== null && readAt(shown.state, shown.state.selection.main.head) !== undefined);
  };

  const publishDocument = () => {
    const now = document?.inspection ?? null;
    // While only words are typed the outline stays the same, and nothing is drawn again.
    const outline = now ? withoutPlaces(now.outline) : "";
    if (outline !== outlined || now === null) setInspected(now);
    outlined = outline;
    const of = (severity: string) => now?.problems.filter((problem) => problem.severity === severity).length ?? 0;
    setCounts({ errors: of("error"), warnings: of("warning") });
    if (!now) setSelected(null);
  };

  /** A step of a document that this one uses is no place in this text: its lines are those of the `use`. */
  const inThisText = (file: OpenFile, id: StepId | null) => {
    const { steps } = foundIn(file.state);
    while (id !== null && !steps.some((step) => step.id === id)) id = /^(.*)\.\w+(\[\d+\])?$/.exec(id)?.[1] ?? null;
    return id;
  };

  let wanted: StepId | null = null;
  const publishSelected = (file: OpenFile) => {
    if (file !== document) return;
    const { selected: here } = foundIn(file.state);
    // The step inside a `use` stays selected as long as the `use` is.
    if (wanted === null || inThisText(file, wanted) !== here) wanted = here;
    setSelected(wanted);
  };

  const change = (file: OpenFile, spec: TransactionSpec) => {
    if (view && file === shown) return view.dispatch(spec);
    const transaction = file.state.update(spec);
    file.state = transaction.state;
    changed(file, [transaction]);
  };

  /** Called after every change of a file's editor, by the view and by `change`. */
  const changed = (file: OpenFile, transactions: readonly Transaction[]) => {
    if (transactions.some(({ docChanged }) => docChanged)) readSoon(file);
    publishSelected(file);
    publish();
  };

  const timers = new Map<OpenFile, { inspect: ReturnType<typeof setTimeout>; check: ReturnType<typeof setTimeout> }>();
  const stopReading = (file: OpenFile) => {
    clearTimeout(timers.get(file)?.inspect);
    clearTimeout(timers.get(file)?.check);
    timers.delete(file);
  };
  const readSoon = (file: OpenFile, now = false) => {
    if (file.kind !== "document") return;
    stopReading(file);
    timers.set(file, {
      inspect: setTimeout(() => void read(file, "inspect"), now ? 0 : INSPECT_AFTER_MS),
      check: setTimeout(() => void read(file, "check"), now ? 0 : CHECK_AFTER_MS),
    });
  };
  const read = async (file: OpenFile, how: "inspect" | "check") => {
    const { doc } = file.state;
    const text = doc.toString();
    const isCheck = how === "check";
    try {
      const found = await (isCheck ? core.checkDocument(file.path, text) : core.inspect(text));
      // Something was typed meanwhile, and that is read next. The check knows more than the quick look.
      if (!files.includes(file) || !file.state.doc.eq(doc) || (!isCheck && file.checked?.doc.eq(doc))) return;
      // Half a line can keep all the lines below it from being read. The steps stay until the check.
      if (!isCheck && file.inspection && found.outline.read_to) return;
      if (isCheck) file.checked = { inspection: found, doc };
      file.inspection = isCheck ? found : { ...found, outline: withUsedSteps(found.outline, file.checked?.inspection.outline) };
      if (file === document) publishDocument();
      change(file, { effects: setInspection.of({ inspection: file.inspection, settled: isCheck }) });
    } catch (error) {
      if (files.includes(file)) failed(error);
    }
  };

  const show = (file: OpenFile | null) => {
    if (file === shown) return publish();
    if (view && shown) shown.scroll = view.scrollSnapshot();
    shown = file;
    if (view) {
      view.setState(file?.state ?? noFile());
      if (file?.scroll) view.dispatch({ effects: file.scroll });
    }
    if (file ? file.kind === "document" : files.length === 0) document = file;
    publishDocument();
    if (document) publishSelected(document);
    publish();
  };

  const stepOf = (id: StepId) =>
    allSteps(document?.inspection?.outline.steps ?? []).find(({ step }) => step.document_path === id)?.step;

  const goTo = (id: StepId) => {
    if (!document) return;
    const step = stepOf(id);
    const here = inThisText(document, id);
    if (shown !== document) show(document);
    wanted = id;
    const place = foundIn(document.state).steps.find((it) => it.id === here);
    if (place && step) {
      const { doc } = document.state;
      const lineStart = (at: number) => doc.lineAt(at).from;
      change(document, {
        selection: { anchor: place.from },
        effects: [
          selectStep.of(here),
          // The starts of its first and last line: sideways the text goes back to its left edge.
          EditorView.scrollIntoView(EditorSelection.range(lineStart(place.headTo), lineStart(place.from))),
        ],
      });
    } else setSelected(id);
  };

  const openFile = async (path: string) => {
    try {
      const known = fileAt(path);
      if (known) return show(known);
      const { text, version } = await core.readFile(path);
      // A second press while it was read.
      const meanwhile = fileAt(path);
      if (meanwhile) return show(meanwhile);
      const kind = theFolder?.files.find((file) => file.path === path)?.kind ?? "prompt";
      const file: OpenFile = {
        path,
        kind,
        version,
        disk: null,
        saving: null,
        inspection: null,
        checked: null,
        scroll: null,
        state: editorFor(path, kind, text, {
          vocabulary: () => words,
          inspection: () => fileAt(path)?.inspection ?? null,
          onGoTo: goTo,
        }),
        saved: null!,
      };
      file.saved = file.state.doc;
      files = [...files, file];
      show(file);
      readSoon(file, true);
    } catch (error) {
      failed(error);
    }
  };

  /** Puts what is on the disk in place of the text. It can be undone. */
  const takeFromDisk = (file: OpenFile, now: FileText) => {
    file.version = now.version;
    file.disk = null;
    const changes = changeBetween(file.state.doc.toString(), now.text);
    // So that it is no change of the person's when the view tells of it.
    file.saved = file.state.changes(changes).apply(file.state.doc);
    change(file, { changes, annotations: Transaction.userEvent.of("reload") });
    file.saved = file.state.doc;
    publish();
  };

  const write = async (file: OpenFile, seen: Version | null): Promise<boolean> => {
    const { doc } = file.state;
    const written = await core.writeFile(file.path, doc.toString(), seen);
    if (written.result === "changed") {
      file.disk = { now: written.now };
      return false;
    }
    file.version = written.version;
    file.saved = doc;
    file.disk = null;
    return true;
  };
  /** Writes over what was read last, or over `seen`. */
  const save = (file: OpenFile, seen?: Version | null): Promise<boolean> => {
    // One after the other: the second one writes over what the first one wrote.
    const saving: Promise<boolean> = (file.saving ?? Promise.resolve(true))
      .then(() => write(file, seen === undefined ? file.version : seen))
      .catch((error: unknown) => {
        failed(error);
        return false;
      })
      .finally(() => {
        if (file.saving === saving) file.saving = null;
        publish();
      });
    file.saving = saving;
    return saving;
  };

  let theFolder: Folder | null = null;
  const takeFolder = (now: Folder) => {
    theFolder = now;
    setFolder(now);
  };

  let looking = false;
  const look = async () => {
    if (!theFolder || looking) return;
    looking = true;
    const [folderThen, sent] = [theFolder, files.map((file) => ({ file, version: file.version }))];
    try {
      const { folder: now, changed: different } = await core.look(
        sent.map(({ file, version }) => ({ path: file.path, version })),
      );
      if (theFolder !== folderThen) return;
      if (now) takeFolder(now);
      let isNews = now !== null;
      for (const { file, version } of sent) {
        // It was saved or closed meanwhile, and the answer is about what was before.
        if (!files.includes(file) || file.version !== version || file.saving) continue;
        const found = different.find(({ path }) => path === file.path);
        if (!found) {
          file.disk = null;
          continue;
        }
        isNews ||= file.disk?.now?.version !== found.now?.version;
        // The same text, or none of the person's own: nothing to ask.
        const isSame = found.now?.text === file.state.doc.toString();
        if (found.now && (isSame || !isEdited(file))) takeFromDisk(file, found.now);
        else file.disk = { now: found.now };
      }
      // What a document names may have changed with the folder or with another file.
      if (isNews && document) readSoon(document, true);
      publish();
    } catch (error) {
      failed(error);
    } finally {
      looking = false;
    }
  };

  const close = (path: string) => {
    const file = fileAt(path);
    if (!file) return;
    const index = files.indexOf(file);
    stopReading(file);
    files = files.filter((other) => other !== file);
    if (file === document) document = files.findLast(({ kind }) => kind === "document") ?? null;
    if (file === shown) show(files[index] ?? files.at(-1) ?? null);
    else show(shown);
  };

  return {
    /** The files of the folder that is open. */
    folder,
    open,
    active,
    documentPath,
    /** What the core says of the document. It stays the same as long as its steps do. */
    inspection,
    counts,
    selected,
    canFix,
    canGoTo,
    /** The file that is shown, if the disk has something else than it. */
    conflict: () => open().find(({ path, disk }) => path === active() && disk !== "same"),
    unsaved: () => open().filter(({ edited }) => edited),

    /** A folder was opened. What was open before is closed. */
    async openFolder({ folder: opened }: OpenedFolder) {
      for (const file of files) stopReading(file);
      files = [];
      show(null);
      takeFolder(opened);
      publish();
      core.vocabulary().then((all) => (words = all), failed);
      const first = opened.files.find(({ kind }) => kind === "document");
      if (first) await openFile(first.path);
    },
    openFile,
    close,
    look,
    /** Selects a step in the text, the outline and the drawing. */
    select: goTo,
    /** Goes on to a step's lines, also in the file of a document that this one uses. */
    async enter(id: StepId) {
      const step = stepOf(id);
      if (step?.file && theFolder?.files.some(({ path }) => path === step.file)) {
        await openFile(step.file);
        if (shown?.path !== step.file) return;
        change(shown, { selection: { anchor: placeOf(shown.state.doc, step.span.start) }, scrollIntoView: true });
      }
      view?.focus();
    },
    saveShown: () => (shown ? save(shown) : Promise.resolve(true)),
    /** Saves a file. If the disk has something else by now, it is shown with that, and isn't saved. */
    async savePath(path: string) {
      const file = fileAt(path);
      const saved = !file || (await save(file));
      if (!saved && file) show(file);
      return saved;
    },
    /** Takes what is on the disk, and gives up the changes here. */
    reload() {
      if (shown?.disk?.now) takeFromDisk(shown, shown.disk.now);
    },
    /** Writes over what is on the disk, which the person has been told of. */
    keepMine: () => (shown?.disk ? save(shown, shown.disk.now?.version ?? null) : Promise.resolve(true)),
    /** What is on the disk, and what is here. */
    difference: () => (shown?.disk?.now ? { disk: shown.disk.now.text, mine: shown.state.doc.toString() } : null),
    find() {
      if (view) openSearchPanel(view);
    },
    nextProblem() {
      if (document && shown !== document) show(document);
      const problem = shown && nextProblem(shown.state);
      if (!shown || !problem) return;
      change(shown, { selection: { anchor: problem.from }, effects: EditorView.scrollIntoView(problem.from, { y: "center" }) });
      view?.focus();
    },
    fix() {
      const fix = shown && fixHere(shown.state);
      if (view && fix) applyFix(view, fix);
    },
    goToRead() {
      const step = shown && readAt(shown.state, shown.state.selection.main.head);
      if (step) goTo(step);
    },
    /** Makes a new document and opens it. Fails with the core's words. */
    async create(path: string, example: string | null) {
      const made = await core.createDocument(path, example);
      await look();
      await openFile(made);
    },
    textElement: () => view?.contentDOM ?? null,
    /** The editor on the page. It shows one file after the other. */
    attach(parent: HTMLElement): () => void {
      const editor = new EditorView({
        parent,
        state: shown?.state ?? noFile(),
        dispatchTransactions(transactions, editor) {
          editor.update(transactions);
          if (!shown) return;
          shown.state = editor.state;
          changed(shown, transactions);
        },
      });
      view = editor;
      if (shown?.scroll) editor.dispatch({ effects: shown.scroll });
      return () => {
        if (shown) shown.scroll = editor.scrollSnapshot();
        editor.destroy();
        if (view === editor) view = null;
      };
    },
  };
}

export type Writing = ReturnType<typeof createWriting>;
