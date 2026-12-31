import { cleanup, fireEvent, screen, within } from "@solidjs/testing-library";
import { settle } from "@ui-sdk/core/testing";
import { describe, expect, it, vi } from "vitest";
import type { BeforeRun, Core, ElectricityReport, Engines, OnlyInCof } from "../core/core";
import { standInCore } from "../core/stand-in-core";
import { open } from "../test/open-studio";
import { QWEN } from "../test/run-model";

const before = (more: Partial<BeforeRun>): BeforeRun => ({
  needs: [],
  settings: [],
  library: [],
  allowed: [],
  not_found: [],
  not_read: [],
  not_fetched: [],
  must_fetch: false,
  asks: [],
  unsupported: [],
  error: null,
  inputs: [],
  last: {},
  model: QWEN,
  ...more,
});

it("says what a document needs, and runs it once that is allowed", async () => {
  const needs = [{ word: "shell", about: "runs programs on this computer", by: ["tests · shell"] }];
  const { startRun, press, key, studio, openFolder } = await open("", {
    beforeRun: async () => before({ needs, asks: ["shell:shell"] }),
  });
  await openFolder();
  await key("Enter", { ctrlKey: true });
  expect((await screen.findByRole("dialog")).textContent).toContain("runs programs on this computer · tests · shell");
  expect(startRun).not.toHaveBeenCalled();
  await press("Cancel");
  expect(startRun).not.toHaveBeenCalled();
  await key("Enter", { ctrlKey: true });
  await press("Allow and Run");
  expect(startRun).toHaveBeenCalledWith("issue.yml", [], { label: null, engine: null, allow: ["shell:shell"] });
  await vi.waitFor(() => expect(studio.screen()).toBe("flow"));
});

it("says before a run that the document has an error, and goes there in Write", async () => {
  const { startRun, press, studio, openFolder } = await open("&refused=yes");
  await openFolder();
  await studio.runDocument(true);
  await settle();
  const dialog = await screen.findByRole("dialog");
  expect(dialog.textContent).toContain("The document has an error: effects[0].type: 'promt' is not one of");
  // Nobody is kept from it.
  expect(within(dialog).getByRole<HTMLButtonElement>("button", { name: "Run" }).disabled).toBe(false);
  await press("Show It in Write");
  await vi.waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  expect(studio.screen()).toBe("write");
  expect(startRun).not.toHaveBeenCalled();
  await vi.waitFor(() => expect(document.activeElement?.closest(".cm-editor")).toBeTruthy());
});

it("says why a run ended before its first step, in the Flow and on Runs", async () => {
  const reason = "'promt' is not one of ['prompt', 'tool', 'use'] — did you mean 'prompt'?";
  const { press, studio, openFolder } = await open("&refused=yes");
  await openFolder();
  await studio.runDocument(true);
  await settle();
  await press("Run");
  await vi.waitFor(() => expect(studio.screen()).toBe("flow"));
  const why = await screen.findByRole("region", { name: "Why it failed" });
  expect(why.textContent).toContain("The run ended before its first step");
  expect(why.textContent).toContain(reason);
  studio.show("runs");
  await settle();
  const line = await screen.findByRole("option", { selected: true });
  expect(line.textContent).toContain(reason);
});

it("asks for the inputs, with those of the last time, and not without one that is needed", async () => {
  const span = { start: { line: 0, column: 0, offset: 0 }, end: { line: 0, column: 0, offset: 0 } };
  const input = { declared: true, type: "string", default: null, description: null, document_path: "", span };
  const inputs = [
    { ...input, name: "issue", required: true },
    { ...input, name: "tone", required: false, default: '"kind"' },
  ];
  const { startRun, press, openFolder } = await open("", {
    beforeRun: async () => before({ inputs, last: { issue: "a bug" } }),
  });
  await openFolder();
  await press("▶ Run");
  const issue = await screen.findByRole<HTMLTextAreaElement>("textbox", { name: "issue string" });
  expect(issue.value).toBe("a bug");
  expect(screen.getByRole<HTMLTextAreaElement>("textbox", { name: "tone string, optional" }).value).toBe("kind");
  fireEvent.input(issue, { target: { value: "" } });
  await press("Run");
  expect(screen.getByText("issue is needed.")).toBeTruthy();
  expect(startRun).not.toHaveBeenCalled();
  fireEvent.input(issue, { target: { value: "another" } });
  await press("Run");
  const given = [
    { name: "issue", value: "another" },
    { name: "tone", value: "kind" },
  ];
  expect(startRun).toHaveBeenCalledWith("issue.yml", given, { label: null, engine: null, allow: [] });
});

it("leaves Enter to an input method that ends a word with it", async () => {
  const span = { start: { line: 0, column: 0, offset: 0 }, end: { line: 0, column: 0, offset: 0 } };
  const input = { declared: true, type: "string", default: null, description: null, document_path: "", span };
  const { key, press, openFolder } = await open("", {
    beforeRun: async () => before({ inputs: [{ ...input, name: "issue", required: true }] }),
  });
  await openFolder();
  await press("▶ Run");
  const field = await screen.findByRole("textbox", { name: "issue string" });
  field.focus();
  for (const word of [{ isComposing: true }, { keyCode: 229 }]) {
    await key("Enter", word);
    expect(document.activeElement, JSON.stringify(word)).toBe(field);
  }
  await key("Enter", { keyCode: 13 });
  expect(document.activeElement?.textContent).toBe("Run");
});

it("asks once more when the document needs something else than was shown, with the inputs as they were given", async () => {
  const span = { start: { line: 0, column: 0, offset: 0 }, end: { line: 0, column: 0, offset: 0 } };
  const input = { declared: true, type: "string", default: null, description: null, document_path: "", span };
  const inputs = [{ ...input, name: "issue", required: true }];
  const needs = [{ word: "shell", about: "runs programs on this computer", by: ["tests · shell"] }];
  const beforeRun = vi.fn<Core["beforeRun"]>(async () => before({ inputs, needs, asks: ["shell:shell"] }));
  beforeRun.mockResolvedValueOnce(before({ inputs }));
  const refused = async () => Promise.reject(new Error("Nobody has allowed it yet to use shell"));
  const startRun = vi.fn<Core["startRun"]>(async () => "issue").mockImplementationOnce(refused);
  const { press, openFolder } = await open("", { beforeRun, startRun });
  await openFolder();
  await press("▶ Run");
  fireEvent.input(await screen.findByRole("textbox", { name: "issue string" }), { target: { value: "a bug" } });
  await press("Run");
  expect(await screen.findByText("Nobody has allowed it yet to use shell")).toBeTruthy();
  expect(screen.getByRole("dialog").textContent).toContain("It uses: shell");
  expect(screen.getByRole<HTMLTextAreaElement>("textbox", { name: "issue string" }).value).toBe("a bug");
  await press("Allow and Run");
  expect(startRun.mock.calls.map(([, , { allow }]) => allow)).toEqual([[], ["shell:shell"]]);
});

it("names the documents that aren't found before the run", async () => {
  const { press, openFolder } = await open("", {
    beforeRun: async () => before({ not_found: ["lib/child.yml"], asks: ["use:lib/child.yml"] }),
  });
  await openFolder();
  await press("▶ Run");
  const dialog = await screen.findByRole("dialog");
  expect(dialog.textContent).toContain("Not found from here: lib/child.yml");
  expect(dialog.textContent).not.toContain("It uses");
  expect(screen.getByRole("button", { name: "Allow and Run" })).toBeTruthy();
});

it("says which needs are a library document's, and where that yes is kept", async () => {
  const needs = [{ word: "shell", about: "runs programs on this computer", by: ["shelf:list · ls · shell"] }];
  const asks = ["library:ab12:shelf:list · shell"];
  const { startRun, press, openFolder } = await open("", {
    beforeRun: async () => before({ needs, library: [{ name: "shelf:list", place: "~/shelf/list.yml" }], asks }),
  });
  await openFolder();
  await press("▶ Run");
  const dialog = await screen.findByRole("dialog");
  expect(dialog.textContent).toContain("shelf:list · ls · shell");
  expect(dialog.textContent).toContain("From a library: shelf:list (~/shelf/list.yml). That yes is recorded");
  await press("Allow and Run");
  expect(startRun.mock.calls[0]?.[2]).toEqual({ label: null, engine: null, allow: asks });
});

it("shows what the document sets for its run whole, with the reason, and what can't be read", async () => {
  const value = `"/tmp/${"x".repeat(3000)}.sh"`;
  const path = "runtime.adapters.claude_code.binary";
  const settings = [{ path, value, runs: true, about: "adapter program: what Circuitry executes" }];
  const { press, openFolder } = await open("", {
    beforeRun: async () => before({ settings, not_read: ["child.toon"], asks: ["one", "two"] }),
  });
  await openFolder();
  await press("▶ Run");
  const dialog = await screen.findByRole("dialog");
  expect(dialog.textContent).toContain(`▲ ${path} = ${value}adapter program: what Circuitry executes`);
  expect(dialog.textContent).toContain("It sets which program runs");
  expect(dialog.textContent).toContain("Can’t be read here: child.toon. What it needs isn’t known.");
  expect(screen.getByRole("button", { name: "Allow and Run" })).toBeTruthy();
});

it("keeps a document's names from turning its sentences around, and says what is already allowed", async () => {
  const name = `hub:${String.fromCodePoint(0x202e)}${"n".repeat(2000)}`;
  const allowed = [{ name: "learn/http", place: "comes with Circuitry" }];
  const { press, openFolder } = await open("", {
    beforeRun: async () => before({ not_found: [name], allowed, asks: ["one"] }),
  });
  await openFolder();
  await press("▶ Run");
  const dialog = await screen.findByRole("dialog");
  expect(dialog.textContent).toContain("Already allowed: learn/http (comes with Circuitry).");
  const quoted = [...dialog.querySelectorAll("bdi")].find((bdi) => bdi.textContent!.startsWith("hub:"))!;
  expect(quoted.textContent).toMatch(/^hub:\\u\{202e\}n+…n+$/);
  expect(quoted.textContent!.length).toBeLessThan(100);
  expect(quoted.title.length).toBeGreaterThan(2000);
});

it("names the command for a library that wasn't fetched, and runs nothing before that", async () => {
  const why = "use ref 'hub:part' cannot be resolved: run `cof library refresh hub`";
  const { startRun, press, openFolder } = await open("", {
    beforeRun: async () => before({ not_fetched: [why], must_fetch: true, asks: ["use:hub:part"] }),
  });
  await openFolder();
  await press("▶ Run");
  const dialog = await screen.findByRole("dialog");
  expect(dialog.textContent).toContain(why);
  expect(dialog.textContent).not.toContain("Allow it?");
  expect(screen.getByRole<HTMLButtonElement>("button", { name: "Run" }).disabled).toBe(true);
  expect(startRun).not.toHaveBeenCalled();
});

const only = (kind: OnlyInCof["kind"], name: string, steps: string[] = []): OnlyInCof => ({
  kind,
  name,
  steps,
  used: [],
  only_in_run: false,
});
const tool = (name: string, ...steps: string[]) => only("tool", name, steps);
const COF = { version: "0.4.0", new_enough: true, starts_from_a_step: true, place: "~/.local/bin/cof" };

/** The window before a run of what only cof can run, on a computer with this cof. */
async function askedWith(unsupported: OnlyInCof[], cof: Engines["cof"] = COF, address = "", more: Partial<Core> = {}) {
  const engines = async (): Promise<Engines> => ({ electricity: null, cof });
  const opened = await open(address, { beforeRun: async () => before({ unsupported }), engines, ...more });
  await opened.openFolder();
  await opened.press("▶ Run");
  const dialog = await screen.findByRole("dialog");
  await settle();
  const button = screen.getByRole<HTMLButtonElement>("button", { name: "Run with cof" });
  return { ...opened, dialog, button, why: screen.getByRole("region", { name: "Why it runs with cof" }) };
}

it("says once that nine steps with two tools run with cof, and which they are only on demand", async () => {
  const extract = tool("pdf_extract", "extracted", "b", "c", "d", "e");
  const { startRun, press, why, dialog } = await askedWith([extract, tool("python_eval", "pages", "g", "h", "i")]);
  const sentence = "This one runs with cof. electricity doesn’t have these tools yet: pdf_extract, python_eval.";
  expect(why.querySelector("p")!.textContent.trim()).toBe(sentence);
  // It is all that a screen reader says of it when the window opens.
  const about = document.getElementById(dialog.getAttribute("aria-describedby")!)!;
  expect(about.textContent.trim()).toBe(sentence);
  const steps = why.querySelector("details")!;
  expect(why.children).toHaveLength(2);
  expect(steps.open).toBe(false);
  expect(steps.querySelector("summary")!.textContent).toBe("Which steps use them");
  const lines = [...steps.querySelectorAll("dl > div")].map((line) => line.textContent);
  expect(lines).toEqual(["pdf_extractextracted, b, c, d, e", "python_evalpages, g, h, i"]);
  await press("Run with cof");
  expect(startRun.mock.calls[0]?.[2]).toEqual({ label: null, engine: "cof", allow: [] });
});

it("names three tools and counts the others, and has a short sentence for each other reason", async () => {
  const tools = ["pdf_extract", "python_eval", "web_search", "notion", "slack"].map((name) => tool(name, `a_${name}`));
  const others: OnlyInCof[] = [
    only("field", "plugins"),
    only("field", "runtime.persistence"),
    only("adapter", "litellm", ["say"]),
  ];
  const { why } = await askedWith([...others, ...tools]);
  expect(why.querySelector("p")!.textContent.trim()).toBe(
    "This one runs with cof. electricity doesn’t have these tools yet: pdf_extract, python_eval, web_search and 2 more. " +
      "Its plugins work only in cof. Its runtime.persistence works only in cof. Its adapter litellm works only in cof.",
  );
  const all = [...why.querySelectorAll("dt")].map((name) => name.textContent);
  expect(all).toEqual(["litellm", ...tools.map(({ name }) => name)]);
});

it("names a used document only in what unfolds, with its steps that have the tool", async () => {
  const used = [
    { document: "parts/read.yml", steps: ["extracted", "also"] },
    { document: "shelf:pdf", steps: ["pages"] },
  ];
  const { why } = await askedWith([
    { ...tool("pdf_extract", "own"), used },
    { ...tool("python_eval"), used: used.slice(1) },
  ]);
  const sentence = "This one runs with cof. electricity doesn’t have these tools yet: pdf_extract, python_eval.";
  expect(why.querySelector("p")!.textContent.trim()).toBe(sentence);
  const lines = [...why.querySelectorAll("dd")].map((its) => [...its.children].map((line) => line.textContent));
  expect(lines).toEqual([["own", "parts/read.yml: extracted, also", "shelf:pdf: pages"], ["shelf:pdf: pages"]]);
});

it("says of what the document doesn't have that it is the config's, or the run's", async () => {
  const of = (kind: OnlyInCof["kind"], name: string): OnlyInCof => ({ ...only(kind, name), only_in_run: true });
  const { why } = await askedWith([of("field", "runtime.persistence"), of("field", "plugins"), of("adapter", "litellm")]);
  expect(why.textContent.trim()).toBe(
    "This one runs with cof. The config’s runtime.persistence works only in cof. The config’s plugins work only in cof. " +
      "The run’s adapter litellm works only in cof.",
  );
});

it("runs with electricity once a model was chosen whose adapter that has", async () => {
  const chooseModel = vi.fn<Core["chooseModel"]>(async () => ({ model: QWEN, unsupported: [] }));
  const { startRun, press } = await askedWith([{ ...only("adapter", "litellm"), only_in_run: true }], COF, "", { chooseModel });
  await press("Change…");
  fireEvent.keyDown(await screen.findByRole("combobox"), { key: "Enter" });
  await screen.findByRole("button", { name: "Run" });
  expect(screen.queryByRole("region", { name: "Why it runs with cof" })).toBeNull();
  await press("Run");
  expect(startRun.mock.calls[0]?.[2]).toEqual({ label: null, engine: null, allow: [] });
});

it("has nothing to unfold where no step is the reason", async () => {
  const { why } = await askedWith([only("field", "runtime.persistence")]);
  expect(why.textContent.trim()).toBe("This one runs with cof. Its runtime.persistence works only in cof.");
});

it("says first that there is no cof, or none that can run it, and what to do", async () => {
  const old = { version: "0.2.0", new_enough: false, starts_from_a_step: false, place: "~/bin/cof" };
  const cases: [Engines["cof"], string, string, string][] = [
    [null, "", "▲ cof isn’t installed here, and this one needs it.", "curl -fsSL https://circuitry.studio/install.sh | sh"],
    [null, "&platform=windows", "▲ cof isn’t installed here, and this one needs it.", "py -m pip install -U https://"],
    [{ ...old, version: null }, "", "▲ cof at ~/bin/cof doesn’t say its version, and this one needs cof.", "cof --version"],
    [old, "", "▲ cof 0.2.0 at ~/bin/cof is too old for the Studio, and this one needs cof.", "curl -fsSL"],
  ];
  for (const [cof, address, first, command] of cases) {
    const { why, dialog, button } = await askedWith([tool("pdf_extract", "extracted")], cof, address);
    const about = document.getElementById(dialog.getAttribute("aria-describedby")!)!;
    expect(why.firstElementChild).toBe(about);
    expect(about.textContent).toBe(first);
    // It comes only once the engines are known, and the window can have been read out by then.
    expect(within(dialog).getByRole("alert")).toBe(about);
    expect(why.querySelector(".cof-install")!.textContent).toContain(command);
    expect(why.textContent).toContain("electricity doesn’t have this tool yet: pdf_extract.");
    expect(why.textContent).not.toContain("This one runs with cof");
    expect(why.querySelector("summary")!.textContent).toBe("Which steps use it");
    expect(button.disabled).toBe(true);
    cleanup();
  }
});

it("asks about the runs that go before it quits", async () => {
  const [leave, stopRun] = [vi.fn(async () => {}), vi.fn(async () => {})];
  const { quit, press } = await open("", { leave, stopRun });
  await quit(["one", "two"]);
  expect(leave).not.toHaveBeenCalled();
  await press("Stop Them");
  expect(stopRun.mock.calls).toEqual([["one"], ["two"]]);
  expect(leave).toHaveBeenCalledTimes(1);

  await quit(["one"]);
  await press("Cancel");
  expect(leave).toHaveBeenCalledTimes(1);
  await quit(["one"]);
  await press("Leave It Running");
  expect(stopRun).toHaveBeenCalledTimes(2);
  expect(leave).toHaveBeenCalledTimes(2);
  // Closing the window leaves them going, and doesn't ask.
  await quit([]);
  expect(leave).toHaveBeenCalledTimes(3);
});

it("stays when a run can't be stopped, and asks about that one again", async () => {
  const leave = vi.fn(async () => {});
  const refused = async () => Promise.reject(new Error("Can't stop the run. Stop it once more to end it at once"));
  const stopRun = vi.fn<Core["stopRun"]>(async (id) => (id === "one" ? undefined : refused()));
  const goingRuns = vi.fn(async () => ["one", "two"]);
  const { quit, press } = await open("", { leave, stopRun, goingRuns });
  // The third one has ended by itself.
  await quit(["one", "two", "three"]);
  await press("Stop Them");
  expect((await screen.findByRole("dialog")).textContent).toContain("Stop it once more");
  expect(leave).not.toHaveBeenCalled();
  stopRun.mockImplementation(async () => {});
  await press("Stop It");
  expect(stopRun.mock.calls.map(([id]) => id)).toEqual(["one", "two", "three", "two"]);
  expect(leave).toHaveBeenCalledTimes(1);

  stopRun.mockImplementation(refused);
  goingRuns.mockResolvedValue([]);
  await quit(["two"]);
  await press("Stop It");
  expect(leave).toHaveBeenCalledTimes(2);
});

it("asks about the tries that go too, and stops them in their own way", async () => {
  const leave = vi.fn(async () => {});
  const stopRun = vi.fn<Core["stopRun"]>(async () => {});
  const stopTry = vi.fn<Core["stopTry"]>(async () => Promise.reject(new Error("Can't stop the run")));
  const goingTries = vi.fn(async () => ["try-1"]);
  const { quit, press } = await open("", { leave, stopRun, stopTry, goingRuns: async () => ["one"], goingTries });
  const dialog = () => screen.getByRole("dialog");
  await quit([], ["try-1"]);
  expect(dialog().textContent).toContain("Leave the Try Going?");
  expect(dialog().textContent).toContain("A try is still going. It can go on without the Studio");
  await press("Cancel");
  await quit(["one"], ["try-1", "try-2"]);
  expect(dialog().textContent).toContain("A run and 2 tries are still going.");
  await press("Stop Them");
  expect([stopRun.mock.calls, stopTry.mock.calls]).toEqual([[["one"]], [["try-1"], ["try-2"]]]);
  // The other try has ended by itself.
  expect(dialog().textContent).toContain("A try is still going.");
  expect(dialog().textContent).toContain("Can't stop the run");
  expect(leave).not.toHaveBeenCalled();
  goingTries.mockResolvedValue([]);
  await press("Stop It");
  expect(leave).toHaveBeenCalledTimes(1);
});

it("shows each dialog once, not again and again, also when a button comes to the page with it", async () => {
  // Showing it sets this attribute. An error is what ends a loop: nothing else gets its turn.
  let shown = 0;
  const setAttribute = Object.getOwnPropertyDescriptor(Element.prototype, "setAttribute")!.value as Element["setAttribute"];
  const spy = vi.spyOn(Element.prototype, "setAttribute").mockImplementation(function (this: Element, name, value) {
    if (name === "popover" && this.matches(".kit-dialog") && ++shown > 10) throw new Error("the dialog is shown without end");
    setAttribute.call(this, name, value);
  });
  try {
    const stopRun = () => Promise.reject(new Error("Can't stop the run"));
    const { studio, quit, press, openFolder } = await open("&needs=yes", { stopRun, goingRuns: async () => ["issue"] });
    await openFolder();
    studio.show("runs");
    await settle();
    // The Write screen comes with its Run button.
    studio.newDocument();
    await settle();
    expect(screen.getByRole("dialog", { name: "New Document" })).toBeTruthy();
    expect(shown).toBe(1);
    studio.setNewDocumentOpen(false);
    await settle();
    await press("▶ Run");
    await screen.findByText(/It uses/);
    expect(shown).toBe(2);
    await press("Cancel");
    await quit(["issue"]);
    await press("Stop It");
    await screen.findByText("Can't stop the run");
    expect(shown).toBe(4);
    await press("Cancel");
    // The question about electricity waits for the run, which brings its own button.
    await press("▶ Run");
    studio.electricity.ask();
    await settle();
    expect(shown).toBe(5);
    await press("Allow and Run");
    await vi.waitFor(() => expect(studio.screen()).toBe("flow"));
    await settle();
    expect(screen.getByRole("dialog", { name: "Replace the Older electricity?" })).toBeTruthy();
    expect(shown).toBe(6);
    studio.electricity.notNow();
    // So it does when the other dialog goes together with a change of the screen.
    studio.show("runs");
    await settle();
    studio.setHelpOpen(true);
    studio.electricity.ask();
    await settle();
    expect(shown).toBe(7);
    studio.setHelpOpen(false);
    studio.show("write");
    await settle();
    expect(screen.getByRole("dialog", { name: "Replace the Older electricity?" })).toBeTruthy();
    expect(shown).toBe(8);
  } finally {
    spy.mockRestore();
  }
});

describe("electricity's own question", () => {
  const older: ElectricityReport = {
    line: "electricity 0.3.0 in ~/bin, older than the Studio’s 0.4.0",
    news: null,
    problem: null,
    older: { place: "~/bin/electricity", version: "0.3.0", ours: "0.4.0" },
    asks: true,
    waits: false,
    path_advice: null,
  };
  const dialogs = () => screen.queryAllByRole("dialog").map((dialog) => dialog.querySelector(".pane-title")?.textContent);
  const QUESTION = "Replace the Older electricity?";

  it("waits until what is asked before a run is answered", async () => {
    let found = (_report: ElectricityReport) => {};
    const lookForElectricity = () => new Promise<ElectricityReport>((resolve) => (found = resolve));
    const { press, openFolder, studio } = await open("&needs=yes", { lookForElectricity });
    await openFolder();
    await press("▶ Run");
    await screen.findByText(/It uses/);
    found(older);
    await settle();
    expect(dialogs()).toEqual(["Run"]);
    await press("Allow and Run");
    await vi.waitFor(() => expect(studio.screen()).toBe("flow"));
    await settle();
    expect(dialogs()).toEqual([QUESTION]);
    await press("Keep 0.3.0");
    expect(dialogs()).toEqual([]);
  });

  it("gives way to what is asked before the window goes, and comes back", async () => {
    const leave = vi.fn(async () => {});
    const replaceElectricity = vi.fn<Core["replaceElectricity"]>();
    const { quit, press } = await open("", { leave, lookForElectricity: async () => older, replaceElectricity });
    expect(dialogs()).toEqual([QUESTION]);
    await quit(["one"]);
    expect(dialogs()).toEqual(["Leave the Run Going?"]);
    await press("Cancel");
    expect(dialogs()).toEqual([QUESTION]);
    await quit(["one"]);
    await press("Leave It Running");
    expect(leave).toHaveBeenCalledTimes(1);
    // Nobody has answered it, so nothing is replaced.
    expect(replaceElectricity).not.toHaveBeenCalled();
  });
});

it("names the electricity that would run it, also when it was replaced meanwhile", async () => {
  const { press, openFolder } = await open("&needs=yes&electricity=older");
  await press("Keep 0.3.0");
  await openFolder();
  await press("▶ Run");
  await vi.waitFor(() => expect(screen.getByRole("dialog").textContent).toContain("issue.yml with electricity 0.3.0"));
  await press("Cancel");
  await press(/older than the Studio’s 0.4.0/);
  await press("Replace It with 0.4.0");
  await press("▶ Run");
  await vi.waitFor(() => expect(screen.getByRole("dialog").textContent).toContain("issue.yml with electricity 0.4.0"));
});

it("updates its own electricity once no run goes any more", async () => {
  const report = { news: null, problem: null, older: null, asks: false, path_advice: null };
  const waiting = { ...report, line: "electricity 0.3.0 in ~/.local/bin, updated to 0.4.0 when no run goes", waits: true };
  const updated = { ...report, line: "electricity 0.4.0 in ~/.local/bin", waits: false };
  const lookForElectricity = vi.fn<Core["lookForElectricity"]>(async () => updated).mockResolvedValueOnce(waiting);
  const goingRuns = vi.fn(async () => ["one"]);
  const { studio } = await open("", { lookForElectricity, goingRuns });
  expect(screen.getByText(waiting.line)).toBeTruthy();
  await studio.electricity.lookAgain();
  expect(lookForElectricity).toHaveBeenCalledTimes(1);
  goingRuns.mockResolvedValue([]);
  await studio.electricity.lookAgain();
  await settle();
  expect(screen.getByText(updated.line)).toBeTruthy();
  await studio.electricity.lookAgain();
  expect(lookForElectricity).toHaveBeenCalledTimes(2);
});

it("lists the runs, selects one with the arrow keys and dismisses it", async () => {
  const { key, studio } = await open();
  const selected = () => screen.getByRole("option", { selected: true }).textContent;
  screen.getByRole("listbox", { name: "Runs" }).focus();
  expect(selected()).toContain("sandy-coyote");
  await key("ArrowDown");
  expect(selected()).toContain("Two chapters");
  await key("x");
  expect(screen.queryByText("Two chapters")).toBeNull();
  expect(selected()).toContain("round-marble");
  await key("Enter");
  await vi.waitFor(() => expect(studio.screen()).toBe("flow"));
  expect(screen.getByRole("heading", { level: 1 }).textContent).toBe("wait.yml");
});

it("names the used documents that have changed since the run, are gone or can't be found, whose steps aren't drawn", async () => {
  const { studio } = await open();
  await studio.openRun("issue");
  await settle();
  expect(screen.queryByText(/changed since the run/)).toBeNull();
  cleanup();
  const standIn = standInCore(new URLSearchParams("platform=linux"));
  const runDocument: Core["runDocument"] = async (run) => ({
    ...(await standIn.runDocument(run))!,
    left_out: ["parts/a.yml", "mine:end"],
  });
  const other = await open("", { ...standIn, runDocument });
  await other.studio.openRun("issue");
  const said = await screen.findByText(/changed since the run/);
  expect(said.textContent).toBe(
    "These documents have changed since the run, are gone, or can’t be found from here, so their steps aren’t shown: parts/a.yml, mine:end",
  );
});
