import type { Core, FileText, ProjectFile, Version, Vocabulary, Example } from "./core";
import recorded from "./recorded-vocabulary.json";

type FolderCore = Pick<
  Core,
  | "chooseFolder"
  | "openLastFolder"
  | "recentFolders"
  | "openRecentFolder"
  | "recentDocuments"
  | "rememberDocument"
  | "look"
  | "readFile"
  | "writeFile"
  | "createDocument"
  | "documentExamples"
  | "vocabulary"
  | "unsavedUsed"
>;

/** The files of the folder that the stand-in opens, and the recorded documents that are in them. */
const DOCUMENTS = { "issue.yml": "issue", "triage.yml": "patterns/classify_then_route", "release.yml": "chain" };
const PROMPTS = { "prompts/tone.md": "Write as you would to a colleague.\n", "tests/issue.yml": "replies: []\n" };

const PATH = "~/code/parse-duration";

/**
 * A folder in the browser's memory, with the rules of `studio-core`'s `project`. Tests change its
 * files as another program would, with `studioDisk` on the page's window.
 */
export function standInFolder(documents: () => Promise<{ name: string; text: string }[]>): FolderCore {
  let disk: Promise<Map<string, string>> | undefined;
  let shown = "";
  let contents = "";
  let remembered: string[] = [];
  const files = () => (disk ??= fill());
  const fill = async () => {
    const all = await documents();
    const text = (name: string) => all.find((document) => document.name === name)?.text ?? "";
    const disk = new Map([
      ...Object.entries(DOCUMENTS).map(([path, name]) => [path, text(name)] as const),
      ...Object.entries(PROMPTS),
    ]);
    if (typeof window !== "undefined") Object.assign(window, { studioDisk: disk });
    return disk;
  };
  // The text itself tells contents apart as well as a digest of it.
  const asFile = (text: string | undefined): FileText | null => (text === undefined ? null : { text, version: text as Version });
  const list = async () => {
    const kindOf = (path: string, text: string): ProjectFile["kind"] =>
      /^effects:/m.test(text) ? "document" : path.startsWith("tests/") ? "test" : "prompt";
    const found = Array.from(await files(), ([path, text]): ProjectFile => ({ path, kind: kindOf(path, text) }));
    const inFolder = ({ path }: ProjectFile) => (path.includes("/") ? 1 : 0);
    found.sort((a, b) => inFolder(a) - inFolder(b) || (a.path < b.path ? -1 : 1));
    return { name: "parse-duration", branch: "main", files: found, cut: false };
  };
  const contentsNow = async () => JSON.stringify([...(await files())]);
  const open = async () => {
    const folder = await list();
    shown = JSON.stringify(folder);
    contents = await contentsNow();
    return { path: PATH, folder };
  };
  return {
    chooseFolder: open,
    openLastFolder: async () => null,
    // Shown is a folder once it was opened, and at a first start there is none.
    recentFolders: async () => (shown ? [PATH] : []),
    openRecentFolder: open,
    recentDocuments: async () => remembered.map((path) => ({ path, folder: PATH, folder_name: "parse-duration" })),
    async rememberDocument(path) {
      remembered = [path, ...remembered.filter((known) => known !== path)];
    },
    async look(openFiles) {
      const now = await files();
      const folder = await list();
      const isNew = JSON.stringify(folder) !== shown;
      shown = JSON.stringify(folder);
      const before = contents;
      contents = await contentsNow();
      const changed = openFiles.filter(({ path, version }) => now.get(path) !== version);
      return {
        folder: isNew ? folder : null,
        contents_changed: contents !== before,
        changed: changed.map(({ path }) => ({ path, now: asFile(now.get(path)) })),
      };
    },
    async readFile(path) {
      const file = asFile((await files()).get(path));
      if (!file) throw new Error(`${path} is gone`);
      return file;
    },
    async writeFile(path, text, seen) {
      const now = (await files()).get(path);
      if ((now ?? null) !== seen) return { result: "changed", now: asFile(now) };
      (await files()).set(path, text);
      return { result: "saved", version: text as Version };
    },
    async createDocument(path, example) {
      const name = /\.ya?ml$/i.test(path) ? path : `${path}.yml`;
      const now = await files();
      if (now.has(name)) throw new Error(`There is a file ${name} already`);
      const text = example === null ? recorded.empty : (await documents()).find((document) => document.name === example)?.text;
      if (text === undefined) throw new Error(`There is no example “${example}”`);
      now.set(name, text);
      return name;
    },
    /** By what the texts look like: a real document is read by the core. */
    async unsavedUsed(of, names) {
      const now = await files();
      const used: string[] = [];
      let readsMore = false;
      /** Answers with the first document that isn't saved. */
      const read = (path: string, isText: boolean): string | null => {
        if (names.includes(path) && !isText) return path;
        const text = now.get(path) ?? "";
        const named = (key: string) => Array.from(text.matchAll(new RegExp(`\\b${key}: ([\\w./-]+)`, "g")), ([, name]) => name!);
        const folder = path.slice(0, path.lastIndexOf("/") + 1);
        readsMore ||= /\bfile: \{from:|\bpath: .*\{\{/.test(text);
        used.push(...named("file").flatMap((file) => names.filter((name) => name === folder + file)));
        for (const part of named("path")) {
          const first = now.has(part) || names.includes(part) ? read(part, false) : null;
          if (first !== null) return first;
        }
        return null;
      };
      // Each recorded run is of the document with its name, and the text that ran stands for it in a try.
      const first = read(of.document ?? `${of.go_on ?? of.try!.run}.yml`, of.try !== undefined);
      if (first !== null) return { used: [first], may_read: [] };
      return { used, may_read: readsMore ? names.filter((name) => !used.includes(name)) : [] };
    },
    documentExamples: async () => recorded.examples as Example[],
    vocabulary: async () => recorded.vocabulary as Vocabulary,
  };
}
