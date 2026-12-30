import { cleanup, fireEvent, render, screen, within } from "@solidjs/testing-library";
import { settle } from "@ui-sdk/core/testing";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { App } from "../App";
import type { BeforeStart, Core, OnlyInCof, Theme, TryStep } from "../core/core";
import recordedThemes from "../core/recorded-themes.json";
import { firstSettings, standInCore } from "../core/stand-in-core";
import { recordedTries } from "../core/stand-in-tries";
import { createStudio, StudioContext } from "../studio";

const REVIEW = "prime.triage.fix.iter_1.review";

beforeEach(() => {
  window.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} }) as unknown as MediaQueryList;
});
afterEach(cleanup);

/** The view for trying the review, which is another step here. */
async function tryIt(more: Partial<TryStep>, core: Partial<Core> = {}) {
  const { step } = await recordedTries();
  const standIn = standInCore(new URLSearchParams("platform=linux"));
  const all: Core = { ...standIn, tryStepOf: async () => ({ ...step, ...more }), ...core };
  const studio = createStudio({
    core: all,
    themes: { themes: recordedThemes as Theme[], problems: [], folder: "" },
    settings: firstSettings,
    info: { version: "1", platform: "linux" },
    systemDark: () => true,
  });
  render(() => (
    <StudioContext value={studio}>
      <App core={all} />
    </StudioContext>
  ));
  await settle();
  await studio.openRun("issue");
  await settle();
  studio.watching.selectOnceThere("issue", REVIEW);
  await settle();
  await studio.tryStep();
  await settle();
  const key = async (key: string, init: KeyboardEventInit = {}) => {
    fireEvent.keyDown(document.activeElement ?? document.body, { key, ...init });
    await settle();
  };
  return { studio, key };
}

it("says of a command what it does again, before it does it", async () => {
  const { before_try, step } = await recordedTries();
  const does = { key: "start:1", kind: "does" as const, text: "send does this again: mail -s done team" };
  const beforeTry = vi.fn(async (): Promise<BeforeStart> => ({ ...before_try, notes: [does], asks: [does.key] }));
  const tryStep = vi.fn<Core["tryStep"]>(async () => "try-1");
  const as_it_ran = { ...step.as_it_ran, provider: "shell", model: null, line: "shell", question: null };
  const tool = { kind: "tool", names: ["send"], prompt: null, no_prompt: null, as_it_ran };
  const { studio, key } = await tryIt(tool, { beforeTry, tryStep });
  expect(studio.screen()).toBe("try");
  expect(screen.getByText(/send is no prompt\. A try runs it again as it is/)).toBeTruthy();
  expect(screen.queryByRole("button", { name: "Keep This Prompt" })).toBeNull();
  // There is no model to change, and no question after it.
  expect(screen.queryByRole("button", { name: /Add a Model/ })).toBeNull();
  expect(screen.getByText("only this step runs. The rest of the document waits.")).toBeTruthy();
  await key("Enter", { ctrlKey: true });
  expect(screen.getByRole("dialog").textContent).toContain("send does this again: mail -s done team");
  expect(tryStep).not.toHaveBeenCalled();
  fireEvent.click(screen.getByRole("button", { name: "Allow and Try" }));
  await settle();
  expect(tryStep.mock.calls[0]![3].allow).toEqual(["start:1"]);
});

it("says why a prompt can't be changed, and tries it as it is", async () => {
  const no_prompt = "The run finds the file of this prompt itself, so there is no text to change here";
  await tryIt({ prompt: null, no_prompt });
  expect(screen.getByText(no_prompt)).toBeTruthy();
});

it("says why a prompt can't be kept, and changes nothing", async () => {
  const why = "This step is written in learn/review, which belongs to a library";
  const { studio } = await tryIt({}, { keep: async () => Promise.reject(new Error(why)) });
  studio.trying.setText("Another one");
  await settle();
  fireEvent.click(screen.getAllByRole("button", { name: /Keep This Prompt/ })[0]!);
  await screen.findByText(why);
  expect(studio.writing.open()).toEqual([]);
});

it("stays where it is for a step that can't be tried", async () => {
  const cannot = "The text of the document that ran isn't there any more";
  const { studio } = await tryIt({ cannot });
  expect(studio.screen()).toBe("flow");
  await screen.findByText(cannot);
});

/** The dialog before a new run goes on from the review, with what the core says before it. */
async function goOn(core: Partial<Core>) {
  const opened = await tryIt({}, core);
  opened.studio.backFromTrying();
  await settle();
  await opened.studio.goOnFromHere();
  await settle();
  const press = async (name: string) => {
    fireEvent.click(screen.getByRole("button", { name }));
    await settle();
  };
  return { ...opened, press };
}
const changed = { key: "start:2", kind: "changed" as const, text: "issue.yml has changed since this run" };
const writes = { key: "start:1", kind: "writes-over" as const, text: "review runs again and uses the same name" };

it("keeps the value that was written when there is more to say, and goes on with it after the yes", async () => {
  const { before_go_on } = await recordedTries();
  const beforeGoOn = vi.fn(async (): Promise<BeforeStart> => before_go_on);
  const goOnFrom = vi.fn<Core["goOn"]>(async () => Promise.reject(new Error(changed.text)));
  const { press } = await goOn({ beforeGoOn, goOn: goOnFrom });
  await press("Give It a Value");
  const field = () => screen.getByRole<HTMLTextAreaElement>("textbox", { name: "Its value" });
  fireEvent.input(field(), { target: { value: "Approve it." } });
  // Somebody saves the document while the dialog is open.
  beforeGoOn.mockResolvedValue({ ...before_go_on, notes: [changed], asks: [changed.key] });
  await press("Go On");
  expect(screen.getByRole("dialog").textContent).toContain(`▲ ${changed.text}.`);
  expect(within(screen.getByRole("dialog")).getByRole("alert").textContent).toContain(changed.text);
  expect(field().value).toBe("Approve it.");
  expect(screen.getByRole("button", { name: "Give It a Value" }).getAttribute("aria-pressed")).toBe("true");
  await press("Allow and Go On");
  const calls = goOnFrom.mock.calls.map(([, , value, { allow }]) => ({ value, allow }));
  expect(calls).toEqual([
    { value: { value: "Approve it." }, allow: [] },
    { value: { value: "Approve it." }, allow: [changed.key] },
  ]);
});

it("says only what is so for the choice, and keeps what was written while one looks at the other", async () => {
  const { before_go_on } = await recordedTries();
  const again = { ...before_go_on, notes: [writes], asks: [writes.key] };
  const { press } = await goOn({ beforeGoOn: async (_run, _step, value) => (value === "nothing" ? again : before_go_on) });
  const dialog = screen.getByRole("dialog");
  expect(dialog.textContent).toContain(writes.text);
  await press("Give It a Value");
  expect(dialog.textContent).not.toContain(writes.text);
  fireEvent.input(screen.getByRole("textbox", { name: "Its value" }), { target: { value: "Approve it." } });
  await press("Run It Again");
  expect(dialog.textContent).toContain(writes.text);
  await press("Give It a Value");
  expect(screen.getByRole<HTMLTextAreaElement>("textbox", { name: "Its value" }).value).toBe("Approve it.");
});

it("goes on with the reply whose button is pressed, whichever is chosen", async () => {
  const goOnFrom = vi.fn<Core["goOn"]>(async () => Promise.reject(new Error("not here")));
  const standIn = standInCore(new URLSearchParams("tries=yes"));
  const { studio } = await tryIt(
    {},
    { tries: (run) => standIn.tries(run), goOn: goOnFrom, beforeGoOn: async () => (await recordedTries()).before_go_on },
  );
  const [first, second] = studio.trying.tries();
  expect(studio.trying.chosen()).toBe(second!.id);
  // As a screen reader presses it: with no pointer and no focus.
  fireEvent.click(screen.getAllByRole("button", { name: /Go On with This Reply/ })[0]!);
  await settle();
  expect(goOnFrom.mock.calls[0]![2]).toEqual({ try: first!.id });
});

it("tries the step with a model that is found by typing, with its level of thinking", async () => {
  const tryStep = vi.fn<Core["tryStep"]>(async () => "try-1");
  const { studio, key } = await tryIt({}, { tryStep });
  studio.trying.openModels();
  await vi.waitFor(() => expect(screen.getAllByRole("option").length).toBeGreaterThan(3));
  const dialog = screen.getByRole("dialog", { name: "Add a Model" });
  // A try has no settings to go back to.
  expect(dialog.textContent).not.toContain("As in the Settings");
  fireEvent.input(within(dialog).getByRole("combobox"), { target: { value: "sonnet-5" } });
  await settle();
  fireEvent.click(within(dialog).getByRole("radio", { name: "low" }));
  await settle();
  within(dialog).getByRole("combobox").focus();
  await key("Enter");
  await vi.waitFor(() => expect(tryStep).toHaveBeenCalledTimes(1));
  expect(tryStep.mock.calls[0]![2].model).toEqual({ provider: "pi", model: "anthropic/claude-sonnet-5-5:low" });
  expect(studio.trying.modelsOpen()).toBe(false);
});

it("says once before a try that its prompt goes somewhere else", async () => {
  const { before_try } = await recordedTries();
  const model = { ...before_try.run.model, leaves: "Its prompts go to Anthropic, through pi" };
  const beforeTry = vi.fn(async (): Promise<BeforeStart> => ({ ...before_try, run: { ...before_try.run, model } }));
  const tryStep = vi.fn<Core["tryStep"]>(async () => "try-1");
  const { studio } = await tryIt({}, { beforeTry, tryStep });
  await studio.trying.try({ provider: "pi", model: "anthropic/claude-opus-5-6" });
  await settle();
  expect(screen.getByRole("dialog").textContent).toContain("▲ Its prompts go to Anthropic, through pi.");
  expect(tryStep).not.toHaveBeenCalled();
  fireEvent.click(within(screen.getByRole("dialog")).getByRole("button", { name: "Try" }));
  await settle();
  expect(tryStep.mock.calls[0]![3].allow).toEqual([]);

  await studio.trying.try();
  await settle();
  expect(tryStep).toHaveBeenCalledTimes(2);
  expect(screen.queryByRole("dialog")).toBeNull();
  // Somewhere else is another thing to say.
  model.leaves = "Its prompts go to OpenAI, through pi";
  await studio.trying.try();
  await settle();
  expect(screen.getByRole("dialog").textContent).toContain("▲ Its prompts go to OpenAI, through pi.");
  expect(tryStep).toHaveBeenCalledTimes(2);
  fireEvent.click(within(screen.getByRole("dialog")).getByRole("button", { name: "Try" }));
  await settle();
  // And the first place isn't said again when one comes back to it.
  model.leaves = "Its prompts go to Anthropic, through pi";
  await studio.trying.try();
  await settle();
  expect(tryStep).toHaveBeenCalledTimes(4);
  expect(screen.queryByRole("dialog")).toBeNull();
});

it("says which model a run has that goes on", async () => {
  await goOn({});
  const model = within(screen.getByRole("dialog")).getByRole("region", { name: "Model" });
  expect(model.textContent).toContain("qwen4 Ollama, from your settings");
});

it("says in the same words that a step is tried with cof, unless that is too old to start from a step", async () => {
  const { before_try } = await recordedTries();
  const its = { steps: ["extracted"], used: [], only_in_run: false };
  const unsupported: OnlyInCof[] = [{ kind: "tool", name: "pdf_extract", ...its }];
  const beforeTry = async (): Promise<BeforeStart> => ({ ...before_try, run: { ...before_try.run, unsupported } });
  for (const [version, starts_from_a_step] of [
    ["0.4.0", true],
    ["0.3.0", false],
  ] as const) {
    const cof = { version, new_enough: true, starts_from_a_step, place: "~/bin/cof" };
    const tryStep = vi.fn<Core["tryStep"]>(async () => "try-1");
    const { studio } = await tryIt({}, { beforeTry, tryStep, engines: async () => ({ electricity: null, cof }) });
    await studio.trying.try({ provider: "ollama", model: "qwen4" });
    await settle();
    const why = within(screen.getByRole("dialog")).getByRole("region", { name: "Why it runs with cof" });
    const button = screen.getByRole<HTMLButtonElement>("button", { name: "Try" });
    expect(why.textContent).toContain("electricity doesn’t have this tool yet: pdf_extract.");
    expect(why.textContent.includes("This one runs with cof.")).toBe(starts_from_a_step);
    expect(why.textContent.includes("▲ cof 0.3.0 at ~/bin/cof is too old to start from a step")).toBe(!starts_from_a_step);
    expect(button.disabled).toBe(!starts_from_a_step);
    // The key for it does what the button does, and nothing more.
    fireEvent.keyDown(button, { key: "Enter", ctrlKey: true });
    await settle();
    expect(tryStep.mock.calls.map(([, , , { engine }]) => engine)).toEqual(starts_from_a_step ? ["cof"] : []);
    cleanup();
  }
});
