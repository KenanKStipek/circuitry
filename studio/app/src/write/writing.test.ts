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
  const writing = createWriting({ core, failed });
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
    const inspect = vi.fn(async (_text: string) => inspection);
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
    expect(inspect.mock.calls[0]![0]).toMatch(/^###? /);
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

  it("is told when the core can't say it", async () => {
    const { failed } = await open({ inspect: () => Promise.reject(new Error("no answer")) });
    expect(failed).toHaveBeenCalledWith(new Error("no answer"));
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
        answer = (now) => resolve({ folder: null, changed: file ? [{ path: file.path, now }] : [] });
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
