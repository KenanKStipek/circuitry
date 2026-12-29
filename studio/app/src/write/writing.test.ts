import { undo } from "@codemirror/commands";
import { EditorView } from "@codemirror/view";
import { flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Core, FileText, Inspection, Version } from "../core/core";
import { standInCore } from "../core/stand-in-core";
import { recorded } from "../test/recorded";
import { CHECK_AFTER_MS, createWriting, INSPECT_AFTER_MS } from "./writing";

const PATCH = "effects[1].then[0].body[0]";

/** The stand-in's folder with `issue.yml` open and in an editor, and what the test answers instead. */
async function open(answers: Partial<Core> = {}) {
  const core: Core = { ...standInCore(new URLSearchParams()), ...answers };
  const failed = vi.fn<(error: unknown) => void>();
  const writing = createWriting({ core, failed, lastRun: () => null });
  const place = document.body.appendChild(document.createElement("div"));
  const detach = writing.attach(place);
  await writing.openFolder((await core.chooseFolder())!);
  const view = EditorView.findFromDOM(place)!;
  const text = () => view.state.doc.toString();
  const type = (words: string) => view.dispatch({ changes: { from: 0, insert: words }, userEvent: "input.type" });
  const wait = async (ms: number) => {
    await vi.advanceTimersByTimeAsync(ms);
    // The stand-in loads its recordings.
    await vi.dynamicImportSettled();
    flush();
  };
  const disk = (window as unknown as { studioDisk: Map<string, string> }).studioDisk;
  await wait(CHECK_AFTER_MS);
  return { writing, core, failed, view, text, type, wait, disk, detach };
}

beforeEach(() => void vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] }));
afterEach(() => {
  vi.useRealTimers();
  document.body.replaceChildren();
});

describe("what is known of the text", () => {
  it("is looked at after a pause, and checked after a longer one", async () => {
    const { inspection } = recorded("issue");
    const inspect = vi.fn(async (_path: string, _text: string) => inspection);
    const checkDocument = vi.fn(async (_path: string, _text: string) => inspection);
    const { type, wait } = await open({ inspect, checkDocument });
    inspect.mockClear();
    checkDocument.mockClear();
    type("#");
    await wait(INSPECT_AFTER_MS - 1);
    type("#");
    await wait(INSPECT_AFTER_MS - 1);
    expect(inspect).not.toHaveBeenCalled();
    await wait(1);
    expect(inspect).toHaveBeenCalledTimes(1);
    expect(inspect.mock.calls[0]![0]).toBe("issue.yml");
    expect(inspect.mock.calls[0]![1]).toMatch(/^###? /);
    expect(checkDocument).not.toHaveBeenCalled();
    await wait(CHECK_AFTER_MS);
    expect(checkDocument).toHaveBeenCalledTimes(1);
  });

  it("isn't what an answer says that comes after the next letter", async () => {
    const answers: ((inspection: Inspection) => void)[] = [];
    const answer = () => answers.at(-1)!(recorded("a misspelt key").inspection);
    const { writing, type, wait } = await open({ inspect: () => new Promise((resolve) => answers.push(resolve)) });
    type("#");
    await wait(INSPECT_AFTER_MS);
    type("#");
    answer();
    await wait(0);
    expect(writing.counts()).toEqual({ errors: 0, warnings: 0 });
    await wait(INSPECT_AFTER_MS);
    answer();
    await wait(0);
    expect(writing.counts()).toEqual({ errors: 1, warnings: 0 });
  });

  it("stays the same for the page while only words are typed", async () => {
    const { writing, view, wait } = await open();
    const before = writing.inspection();
    expect(before?.outline.steps).toHaveLength(2);
    view.dispatch({ changes: { from: view.state.doc.toString().indexOf("Patch this"), insert: "Please. " } });
    await wait(CHECK_AFTER_MS);
    expect(writing.inspection()).toBe(before);
  });

  it("keeps its steps while a line is only half written, and says so after the longer pause", async () => {
    const { writing, view, text, wait } = await open();
    const before = writing.inspection();
    const half = recorded("half a line").text;
    view.dispatch({ changes: { from: 0, to: text().length, insert: half } });
    await wait(INSPECT_AFTER_MS);
    expect(writing.inspection()).toBe(before);
    expect(writing.counts().errors).toBe(0);
    await wait(CHECK_AFTER_MS);
    expect(writing.inspection()?.outline.read_to).not.toBeNull();
    expect(writing.counts().errors).toBe(1);
  });

  it("keeps what only the check can tell while one types on", async () => {
    const { inspection } = recorded("issue");
    const { problems } = recorded("a misspelt key").inspection;
    const gone = { ...problems[0]!, message: "gone.md isn't there", needs_disk: true, span: inspection.outline.steps[0]!.span };
    let onDisk = [gone];
    const { writing, view, type, wait } = await open({
      inspect: async () => inspection,
      checkDocument: async () => ({ ...inspection, problems: onDisk }),
    });
    const told = () => view.dom.querySelector(".problem-box")?.textContent;
    expect(writing.counts().errors).toBe(1);
    expect(told()).toContain("gone.md");
    type("#");
    await wait(INSPECT_AFTER_MS);
    expect(writing.counts().errors).toBe(1);
    expect(told()).toContain("gone.md");
    onDisk = [];
    await wait(CHECK_AFTER_MS);
    expect(writing.counts().errors).toBe(0);
    expect(told()).toBeUndefined();
  });

  it("is told when the core can't say it", async () => {
    const { failed } = await open({ inspect: () => Promise.reject(new Error("no answer")) });
    expect(failed).toHaveBeenCalledWith(new Error("no answer"));
  });
});

describe("a document that uses another file", () => {
  /** `issue.yml` as if it used `triage.yml`: it has as many mistakes as there are `!` in that. */
  async function openUser(more: Partial<Core> = {}) {
    const { inspection } = recorded("issue");
    const [problem] = recorded("a misspelt key").inspection.problems;
    const checkDocument = vi.fn(async (path: string, _text: string): Promise<Inspection> => {
      const used = (window as unknown as { studioDisk: Map<string, string> }).studioDisk.get("triage.yml")!;
      const marks = path === "issue.yml" ? used.split("!").length - 1 : 0;
      return { ...inspection, problems: Array.from({ length: marks }, () => ({ ...problem!, needs_disk: true })) };
    });
    const opened = await open({ inspect: async () => inspection, checkDocument, ...more });
    expect(opened.writing.counts().errors).toBe(0);
    checkDocument.mockClear();
    return { ...opened, checkDocument };
  }

  it("is read again when it is shown", async () => {
    const { writing, type, wait } = await openUser();
    await writing.openFile("triage.yml");
    await wait(0);
    type("#!\n");
    expect(await writing.saveShown()).toBe(true);
    await writing.openFile("issue.yml");
    await wait(0);
    expect(writing.counts().errors).toBe(1);
  });

  it("is read again when that is saved beside it", async () => {
    const { writing, view, wait, disk } = await openUser();
    await writing.openFile("prompts/tone.md");
    disk.set("triage.yml", "#!");
    view.dispatch({ changes: { from: 0, insert: "Hello. " } });
    expect(await writing.saveShown()).toBe(true);
    await wait(0);
    expect(writing.documentPath()).toBe("issue.yml");
    expect(writing.counts().errors).toBe(1);
  });

  it("is read again when another program changes that, open or not, and only then", async () => {
    const { writing, wait, disk, checkDocument } = await openUser();
    await writing.look();
    await wait(0);
    expect(checkDocument).not.toHaveBeenCalled();
    disk.set("triage.yml", `#!\n${disk.get("triage.yml")}`);
    await writing.look();
    await wait(0);
    expect(writing.counts().errors).toBe(1);
    expect(checkDocument).toHaveBeenCalledTimes(1);
  });

  it("isn't what an older check says that ends after the last one", async () => {
    const { inspection } = recorded("issue");
    const [problem] = recorded("a misspelt key").inspection.problems;
    const answers: ((inspection: Inspection) => void)[] = [];
    const { writing, wait, disk } = await open({ checkDocument: () => new Promise((resolve) => answers.push(resolve)) });
    disk.set("triage.yml", "#");
    await writing.look();
    const [older, last] = answers;
    last!({ ...inspection, problems: [problem!] });
    await wait(0);
    older!(inspection);
    await wait(0);
    expect(writing.counts().errors).toBe(1);
  });

  it("gives its place in the outline to another document when it is closed behind a prompt", async () => {
    const { writing, wait } = await open();
    await writing.openFile("prompts/tone.md");
    writing.close("issue.yml");
    await wait(0);
    expect(writing.documentPath()).toBeNull();
    expect(writing.inspection()).toBeNull();
  });
});

describe("the selected step", () => {
  it("is the one that was chosen, with the cursor at its lines", async () => {
    const { writing, view, text } = await open();
    writing.select(PATCH);
    flush();
    expect(writing.selected()).toBe(PATCH);
    expect(text().slice(view.state.selection.main.head)).toMatch(/^type: prompt\n +name: patch/);
    view.dispatch({ selection: { anchor: text().indexOf("name: goal") } });
    flush();
    expect(writing.selected()).toBe("effects[0]");
  });

  it("inside a document that is used leads to its file", async () => {
    const { inspection } = recorded("issue");
    const [goal, triage] = inspection.outline.steps;
    const inside = {
      ...recorded("chain").inspection.outline.steps[1]!,
      file: "release.yml",
      document_path: "effects[0].effects[1]",
    };
    const checked = { ...inspection, outline: { ...inspection.outline, steps: [{ ...goal!, steps: [inside] }, triage!] } };
    const { writing, view, wait } = await open({
      checkDocument: async (path) => (path === "issue.yml" ? checked : recorded("chain").inspection),
    });
    writing.select("effects[0].effects[1]");
    flush();
    expect(writing.selected()).toBe("effects[0].effects[1]");
    expect(writing.active()).toBe("issue.yml");
    await writing.enter("effects[0].effects[1]");
    await wait(INSPECT_AFTER_MS);
    expect(writing.active()).toBe("release.yml");
    expect(view.state.selection.main.head).toBeGreaterThan(0);
    expect(writing.selected()).toBe("effects[1]");
  });
});

describe("saving", () => {
  it("writes over what was read, and says so when that isn't there any more", async () => {
    const { writing, type, wait, disk } = await open();
    type("# mine\n");
    flush();
    expect(writing.unsaved().map(({ path }) => path)).toEqual(["issue.yml"]);
    expect(await writing.saveShown()).toBe(true);
    flush();
    expect(writing.unsaved()).toEqual([]);
    expect(disk.get("issue.yml")).toMatch(/^# mine\n/);
    type("# more\n");
    disk.set("issue.yml", "theirs");
    expect(await writing.saveShown()).toBe(false);
    await wait(0);
    expect(disk.get("issue.yml")).toBe("theirs");
    expect(writing.conflict()).toMatchObject({ path: "issue.yml", disk: "changed" });
    expect(writing.difference()?.disk).toBe("theirs");
    expect(await writing.keepMine()).toBe(true);
    flush();
    expect(disk.get("issue.yml")).toMatch(/^# more\n# mine\n/);
    expect(writing.conflict()).toBeUndefined();
  });

  it("keeps what is typed while it is written as a change", async () => {
    let written = () => {};
    const core = standInCore(new URLSearchParams());
    const writeFile: Core["writeFile"] = async (...of) => {
      await new Promise<void>((resolve) => (written = resolve));
      return core.writeFile(...of);
    };
    const { writing, type, wait } = await open({ ...core, writeFile });
    type("# one\n");
    const saved = writing.saveShown();
    await wait(0);
    type("# two\n");
    // A look meanwhile sees the disk before or after the write, and neither is another program's.
    await writing.look();
    written();
    expect(await saved).toBe(true);
    flush();
    expect(writing.unsaved()).toHaveLength(1);
    await writing.look();
    flush();
    expect(writing.conflict()).toBeUndefined();
  });

  it("shows a file that couldn't be saved before it is left", async () => {
    const { writing, type, disk } = await open();
    type("# mine\n");
    await writing.openFile("triage.yml");
    disk.set("issue.yml", "theirs");
    expect(await writing.savePath("issue.yml")).toBe(false);
    flush();
    expect(writing.active()).toBe("issue.yml");
    expect(writing.conflict()).toBeTruthy();
  });

  it("tells when the disk refuses, and keeps the change", async () => {
    const writeFile = () => Promise.reject(new Error("Can't write issue.yml"));
    const { writing, type, failed } = await open({ writeFile });
    type("# mine\n");
    expect(await writing.saveShown()).toBe(false);
    flush();
    expect(failed).toHaveBeenCalledWith(new Error("Can't write issue.yml"));
    expect(writing.unsaved()).toHaveLength(1);
  });
});

describe("a change on the disk", () => {
  it("is taken when there is none here, and can be undone", async () => {
    const { writing, disk, text, view } = await open();
    const before = text();
    disk.set("issue.yml", `# theirs\n${before}`);
    await writing.look();
    flush();
    expect(text()).toMatch(/^# theirs\n/);
    expect(writing.unsaved()).toEqual([]);
    undo(view);
    flush();
    expect(text()).toBe(before);
    expect(writing.unsaved()).toHaveLength(1);
  });

  it("is a question when there is one here too, until the disk has the old text again", async () => {
    const { writing, disk, text, type } = await open();
    const before = text();
    type("# mine\n");
    disk.set("issue.yml", "theirs");
    await writing.look();
    flush();
    expect(text()).toMatch(/^# mine\n/);
    expect(writing.conflict()?.disk).toBe("changed");
    disk.set("issue.yml", before);
    await writing.look();
    flush();
    expect(writing.conflict()).toBeUndefined();
    disk.delete("issue.yml");
    await writing.look();
    flush();
    expect(writing.conflict()?.disk).toBe("gone");
    expect(await writing.keepMine()).toBe(true);
    expect(disk.get("issue.yml")).toMatch(/^# mine\n/);
  });

  it("is no question when both have made the same one", async () => {
    const { writing, disk, text, type } = await open();
    type("# both\n");
    disk.set("issue.yml", text());
    await writing.look();
    flush();
    expect(writing.conflict()).toBeUndefined();
    expect(writing.unsaved()).toEqual([]);
  });

  it("isn't mixed up with a file that was closed while the disk was looked at", async () => {
    let answer = (_now: FileText) => {};
    const look: Core["look"] = ([file]) =>
      new Promise((resolve) => {
        answer = (now) => resolve({ folder: null, contents_changed: true, changed: file ? [{ path: file.path, now }] : [] });
      });
    const { writing, failed } = await open({ look });
    const looked = writing.look();
    writing.close("issue.yml");
    answer({ text: "theirs", version: "2" as Version });
    await looked;
    flush();
    expect(writing.open()).toEqual([]);
    expect(writing.active()).toBeNull();
    expect(failed).not.toHaveBeenCalled();
  });
});

describe("a text that is put into the files from elsewhere", () => {
  it("is one step to undo in each, and nothing is saved", async () => {
    const { writing, view, text, type, wait, disk } = await open();
    const before = text();
    type("# mine\n");
    const other = [...disk.keys()].find((path) => path !== "issue.yml" && /\.ya?ml$/.test(path))!;
    const saved = [disk.get("issue.yml"), disk.get(other)];
    const now = `# mine\n${before.replace("Ask for one change", "Ask for two changes")}`;
    await writing.replaceTexts([
      { path: "issue.yml", text: now },
      { path: other, text: "effects: []\n" },
    ]);
    await wait(0);
    expect(text()).toBe(now);
    expect(writing.active()).toBe("issue.yml");
    expect(writing.texts()).toContainEqual({ path: other, text: "effects: []\n" });
    expect(writing.unsaved().map(({ path }) => path)).toEqual(expect.arrayContaining(["issue.yml", other]));
    expect([disk.get("issue.yml"), disk.get(other)]).toEqual(saved);
    // What is typed right after it, and what was typed just before, is undone by itself.
    const at = now.indexOf("two changes") + "two".length;
    view.dispatch({ changes: { from: at, insert: " more" }, userEvent: "input.type" });
    expect(text()).toContain("Ask for two more changes");
    undo(view);
    expect(text()).toBe(now);
    undo(view);
    expect(text()).toBe(`# mine\n${before}`);
    undo(view);
    expect(text()).toBe(before);
  });
});
