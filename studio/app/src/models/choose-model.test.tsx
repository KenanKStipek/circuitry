import { fireEvent, screen, within } from "@solidjs/testing-library";
import { settle } from "@ui-sdk/core/testing";
import { beforeEach, expect, it, vi } from "vitest";
import type { Core, RunModel } from "../core/core";
import { standInCore } from "../core/stand-in-core";
import { open } from "../test/open-studio";
import { QWEN } from "../test/run-model";

beforeEach(() => localStorage.clear());

const said = () => screen.getByRole("region", { name: "Model" }).textContent;
const field = () => screen.getByRole<HTMLInputElement>("combobox", { name: /Find a model/ });
const highlighted = () => screen.queryByRole("option", { selected: true })?.textContent ?? null;
const lines = () => screen.getAllByRole("option").map((option) => option.textContent);

/** The window before a run of `issue.yml`, with the keys for the list of models in it. */
async function runWith(address = "", core: Partial<Core> = {}) {
  const app = await open(address, core);
  await app.openFolder();
  const ask = async () => {
    await app.key("Enter", { ctrlKey: true, shiftKey: true });
    await screen.findByRole("region", { name: "Model" });
  };
  await ask();
  const change = async () => {
    await app.press("Change…");
    await vi.waitFor(() => expect(lines().length).toBeGreaterThan(0));
    await settle();
  };
  const type = async (text: string) => {
    fireEvent.input(field(), { target: { value: text } });
    await settle();
  };
  return { ...app, ask, change, type };
}

it("says which model a run will have, how much it thinks, and where that comes from", async () => {
  await runWith("&folder=pi&steps=2");
  expect(said()).toContain("anthropic/claude-opus-5-6 · medium pi, from this folder’s settings");
  expect(said()).toContain("2 steps have a model of their own.");
  expect(document.activeElement?.textContent).toBe("Change…");
});

it("runs with a model that was chosen with the keys, has it again the next time, and takes it back", async () => {
  const chooseModel = vi.fn<Core["chooseModel"]>();
  const standIn = standInCore(new URLSearchParams("platform=linux"));
  const { studio, key, ask, change, type, startRun, press } = await runWith("", {
    chooseModel: chooseModel.mockImplementation((...given) => standIn.chooseModel(...given)),
    runModel: (document) => standIn.runModel(document),
    beforeRun: async (document) => ({ ...(await standIn.beforeRun(document)), inputs: [] }),
  });
  expect(said()).toContain("qwen4 Ollama, from your settings");
  await change();
  expect(document.activeElement).toBe(field());
  expect(highlighted()).toContain("As in the Settings");
  await type("claude opus");
  expect(highlighted()).toBe("anthropic/claude-opus-5-6pi");
  await key("ArrowDown");
  expect(highlighted()).toBe("opusClaude Code");
  await key("Enter");
  expect(chooseModel).toHaveBeenLastCalledWith("issue.yml", { provider: "claude_code", model: "opus" });
  await vi.waitFor(() => expect(said()).toContain("opus Claude Code, your choice for this document"));
  expect(startRun).not.toHaveBeenCalled();
  expect(screen.queryByRole("combobox")).toBeNull();
  expect(document.activeElement?.textContent).toBe("Change…");
  await key("Enter", { ctrlKey: true });
  await vi.waitFor(() => expect(startRun).toHaveBeenCalledTimes(1));

  studio.show("write");
  await settle();
  await ask();
  expect(said()).toContain("opus Claude Code, your choice for this document");
  await change();
  expect(highlighted()).toBe("opusClaude Code ✓");
  await type("settings");
  expect(highlighted()).toBe("As in the Settingsqwen4 · Ollama");
  await key("Enter");
  expect(chooseModel).toHaveBeenLastCalledWith("issue.yml", null);
  await vi.waitFor(() => expect(said()).toContain("qwen4 Ollama, from your settings"));
  await press("Run");
  expect(startRun).toHaveBeenCalledTimes(2);
});

it("takes a name that isn't there only from its line, with the adapter that this has", async () => {
  const { key, change, type } = await runWith();
  await change();
  await type("gpt-9");
  expect(lines()).toEqual(["gpt-9with Ollama", "gpt-9with pi", "gpt-9with Claude Code", "gpt-9with OpenAI"]);
  expect(highlighted()).toBeNull();
  // A name that was only mistyped is no choice, and the form doesn't start either.
  await key("Enter");
  expect(said()).toContain("qwen4");
  expect(screen.getByRole("dialog")).toBeTruthy();
  await key("ArrowUp");
  expect(highlighted()).toBe("gpt-9with OpenAI");
  await key("Enter");
  await vi.waitFor(() => expect(said()).toContain("gpt-9 OpenAI, your choice for this document"));
});

it("puts the level of thinking behind the name of a model of pi, and changes only that", async () => {
  const { key, press, change, type } = await runWith();
  await change();
  expect(screen.queryByRole("group", { name: "Thinking" })).toBeNull();
  await type("gpt-6-mini");
  const level = (name: string) => screen.getByRole<HTMLInputElement>("radio", { name });
  expect(level("As in pi’s Settings").checked).toBe(true);
  fireEvent.click(level("high"));
  await settle();
  await press(/^Use openai\/gpt-6-mini:high/);
  await vi.waitFor(() => expect(said()).toContain("openai/gpt-6-mini · high pi, your choice"));
  await change();
  expect(level("high").checked).toBe(true);
  expect(highlighted()).toBe("openai/gpt-6-minipi ✓");
  level("low").focus();
  fireEvent.click(level("low"));
  await settle();
  await key("Enter");
  await vi.waitFor(() => expect(said()).toContain("openai/gpt-6-mini · low"));
  await change();
  fireEvent.click(level("As in pi’s Settings"));
  await settle();
  // One that can't think has no level, whatever was chosen for another.
  await press("Use openai/gpt-6-mini");
  await vi.waitFor(() => expect(said()).toContain("openai/gpt-6-mini · thinks as in pi’s settings"));
  await change();
  fireEvent.click(level("max"));
  await type("scout");
  expect(screen.queryByRole("radio")).toBeNull();
  await key("Enter");
  await vi.waitFor(() => expect(said()).toContain("groq/llama-4-scout"));
  expect(said()).not.toContain("max");
});

it("closes only the list with Escape, and starts nothing from it", async () => {
  const { key, change, type, startRun } = await runWith();
  await change();
  await type("gpt-6");
  await key("Escape");
  expect(field().value).toBe("");
  fireEvent.keyDown(screen.getByRole("button", { name: "Look Again" }), { key: "Enter", ctrlKey: true });
  await key("Escape");
  expect(startRun).not.toHaveBeenCalled();
  expect(screen.queryByRole("combobox")).toBeNull();
  expect(screen.getByRole("dialog", { name: "Run" })).toBeTruthy();
  await key("Escape");
  expect(screen.queryByRole("dialog")).toBeNull();
});

it("says what can't be reached and what is still asked", async () => {
  const agentModels = vi.fn<Core["agentModels"]>(() => new Promise(() => {}));
  const { change } = await runWith("&ollama=off", { agentModels });
  await change();
  const dialog = screen.getByRole("dialog");
  expect(dialog.textContent).toContain("On This Mac▲ Ollama isn’t running.");
  const status = within(dialog)
    .getAllByRole("status")
    .find((it) => it.textContent.includes("Ollama"));
  expect(status?.textContent).toContain("Ollama isn’t running. Asking pi and Claude Code …");
  expect(agentModels.mock.calls).toEqual([[false]]);
  expect(screen.getByRole<HTMLButtonElement>("button", { name: "Look Again" }).disabled).toBe(true);
});

it("asks the coding agents again when somebody wants that", async () => {
  const agentModels = vi.fn<Core["agentModels"]>(async (again) =>
    again ? [] : [{ name: "Through pi", models: [], problem: "pi names no model. Is it logged in?" }],
  );
  const { change, press } = await runWith("", { agentModels });
  await change();
  expect(screen.getByRole("dialog").textContent).toContain("pi names no model. Is it logged in?");
  await press("Look Again");
  await vi.waitFor(() => expect(screen.getByRole("dialog").textContent).not.toContain("pi names no model"));
  expect(agentModels.mock.calls).toEqual([[false], [true]]);
});

it("says once that the prompts go somewhere else, and doesn't ask about it", async () => {
  const { key, change, type, press, startRun, studio, ask } = await runWith("&leaves=yes");
  expect(said()).not.toContain("go to");
  await change();
  await type("haiku");
  await key("Enter");
  await vi.waitFor(() =>
    expect(said()).toContain("Its prompts go to Anthropic, through pi. So far this document stayed on this computer."),
  );
  await press("Run");
  await vi.waitFor(() => expect(startRun).toHaveBeenCalledTimes(1));
  studio.show("write");
  await settle();
  await ask();
  expect(said()).toContain("claude-haiku-5-5");
  expect(said()).not.toContain("go to");
});

it("stays as it was when a choice can't be kept, and says why", async () => {
  const chooseModel = async () => Promise.reject(new Error("The Studio can't write documents.json"));
  const { key, change, type } = await runWith("", { chooseModel });
  await change();
  await type("molmo");
  await key("Enter");
  const alert = () => within(screen.getByRole("dialog")).getByRole("alert");
  await vi.waitFor(() => expect(alert().textContent).toBe("The Studio can't write documents.json"));
  expect(said()).toContain("qwen4");
});

it("keeps a model's name from turning the sentence around", async () => {
  const name = `qwen${String.fromCodePoint(0x202e)}4`;
  const model: RunModel = { ...QWEN, name, model: name, leaves: `Its prompts go to ${name}` };
  const standIn = standInCore(new URLSearchParams("platform=linux"));
  await runWith("", { beforeRun: async (document) => ({ ...(await standIn.beforeRun(document)), model }) });
  expect(said()).toContain("qwen\\u{202e}4 ");
  expect(said()).not.toContain(name);
});

it("has a small button beside the one that runs, and that one says the model", async () => {
  const { studio, press, key, startRun } = await runWith("", {});
  await key("Escape");
  const run = screen.getByRole("button", { name: "▶ Run" });
  expect(run.title).toBe("");
  run.focus();
  await vi.waitFor(() => expect(run.title).toBe("With qwen4 · Ollama"));
  await press("Run With…");
  await screen.findByRole("region", { name: "Model" });
  expect(startRun).not.toHaveBeenCalled();
  expect(studio.watching.asked()?.isWanted).toBe(true);
});

it("has a default for the Studio's runs, which one takes back in the same place", async () => {
  const { studio, key, openFolder } = await open();
  await key(",", { ctrlKey: true });
  const pane = () => screen.getByRole("region", { name: "Model" });
  await vi.waitFor(() => expect(pane().textContent).toContain("As in Circuitry’s Settings (qwen4 · Ollama)"));
  const change = async () => {
    fireEvent.click(within(pane()).getByRole("button", { name: "Change…" }));
    await vi.waitFor(() => expect(within(pane()).getAllByRole("option").length).toBeGreaterThan(1));
  };
  await change();
  fireEvent.input(field(), { target: { value: "sonnet" } });
  await settle();
  await key("ArrowDown");
  await key("Enter");
  expect(studio.settings().model).toEqual({ provider: "claude_code", model: "sonnet" });
  expect(pane().textContent).toContain("sonnet Claude Code");
  // Escape closes the list first, and then the settings.
  await change();
  field().focus();
  const inPane = () => within(pane()).getByRole("option", { selected: true }).textContent;
  expect(inPane()).toBe("sonnetClaude Code ✓");
  await key("Escape");
  expect(studio.screen()).toBe("settings");
  await key("Escape");
  expect(studio.screen()).toBe("runs");
  await openFolder();
  await key("Enter", { ctrlKey: true });
  await screen.findByRole("dialog");
  expect(said()).toContain("sonnet Claude Code, from the Studio’s settings");
  await key("Escape");
  await key(",", { ctrlKey: true });
  await vi.waitFor(() => expect(pane()).toBeTruthy());
  await change();
  fireEvent.input(field(), { target: { value: "circuitry" } });
  await settle();
  await key("Enter");
  expect(studio.settings().model).toBeNull();
});

it("says which model a run had, in the list and in the window's first line", async () => {
  const { studio } = await open();
  expect(screen.getByRole("option", { name: /parse_duration/ }).textContent).toContain("sonnet");
  await studio.openRun("issue");
  await settle();
  expect(screen.getByRole("banner").textContent).toContain("cof· sonnet");
});
