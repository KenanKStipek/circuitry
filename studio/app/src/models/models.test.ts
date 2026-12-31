import { expect, it, vi } from "vitest";
import type { Core, ModelGroup, ModelList } from "../core/core";
import { QWEN } from "../test/run-model";
import { createModels, groupsFor } from "./models";
import { modelInShort, modelName, modelPlace, splitLevel } from "./words";

const model = (provider: string, model: string, through: string, thinks = false) => ({
  provider,
  model,
  through,
  thinks,
  line: "",
  is_here: false,
});
const list: ModelList = {
  groups: [
    { name: "On This Mac", models: [], problem: "Ollama isn’t running" },
    { name: "From Your Settings", models: [model("pi", "anthropic/claude-opus-5-6", "pi")], problem: null },
  ],
  adapters: [
    { provider: "ollama", word: "Ollama" },
    { provider: "pi", word: "pi" },
  ],
  otherwise: null,
};
const agents: ModelGroup[] = [
  {
    name: "Through pi",
    models: [model("pi", "anthropic/claude-opus-5-6", "pi", true), model("pi", "openai/gpt-6", "pi", true)],
    problem: null,
  },
];
const shown = (typed: string, current: Parameters<typeof groupsFor>[2] = null) =>
  groupsFor(list, agents, current, typed).map(({ name, rows }) => [name, ...rows.map((row) => `${row.model} ${row.through}`)]);

it("has each model once, and says of one from the settings that it can think, as pi does", () => {
  expect(shown("")).toEqual([
    ["On This Mac"],
    ["From Your Settings", "anthropic/claude-opus-5-6 pi"],
    ["Through pi", "openai/gpt-6 pi"],
  ]);
  expect(groupsFor(list, agents, null, "")[1]!.rows[0]!.thinks).toBe(true);
  expect(groupsFor(list, [], null, "")[1]!.rows[0]!.thinks).toBe(false);
});

it("finds a model by any of its words, and offers what was typed as a name with each adapter", () => {
  expect(shown("OPUS pi")).toEqual([["On This Mac"], ["From Your Settings", "anthropic/claude-opus-5-6 pi"]]);
  expect(shown(" gpt-9 ")).toEqual([["On This Mac"], ["Another Name", "gpt-9 Ollama", "gpt-9 pi"]]);
  // Of pi there is one with this name already.
  expect(shown("openai/gpt-6").at(-1)).toEqual(["Another Name", "openai/gpt-6 Ollama"]);
});

it("goes by the name of the model, and of the adapter only by how a word of it begins", () => {
  const here = [model("ollama", "gemma3:12b", "Ollama"), model("ollama", "llama3.2", "Ollama")];
  const local: ModelList = { ...list, groups: [{ name: "On This Mac", models: here, problem: null }] };
  const found = (typed: string) => groupsFor(local, [], null, typed).flatMap(({ rows }) => rows.map(({ model }) => model));
  expect(found("llama")[0]).toBe("llama3.2");
  expect(found("llama")).not.toContain("gemma3:12b");
  expect(found("olla gem")).toEqual(["gemma3:12b"]);
  expect(found("3 oll")).toEqual(["gemma3:12b", "llama3.2"]);
});

it("has the chosen model also when nothing names it, without its level", () => {
  expect(shown("", { provider: "pi", model: "xai/grok-6:high" })[0]).toEqual(["Chosen Now", "xai/grok-6 pi"]);
  expect(shown("", { provider: "pi", model: "openai/gpt-6:high" })).toEqual(shown(""));
});

it("reads a level of thinking only behind a model of pi", () => {
  expect(splitLevel({ provider: "pi", model: "a/b:free:low" })).toEqual({ name: "a/b:free", level: "low" });
  expect(splitLevel({ provider: "pi", model: "a/b:free" })).toEqual({ name: "a/b:free", level: null });
  expect(splitLevel({ provider: "ollama", model: "qwen3:max" })).toEqual({ name: "qwen3:max", level: null });
});

it("says what a run has, also where nobody named a model", () => {
  expect(modelInShort(QWEN)).toBe("qwen4 · Ollama");
  const pi = { ...QWEN, name: "a/b", through: "pi", takes_thinking: true };
  expect(modelName(pi)).toBe("a/b · thinking not set");
  expect(modelName({ ...pi, thinking: "max" })).toBe("a/b · max");
  expect(modelName({ ...QWEN, model: null, name: null, through: "Claude Code" })).toBe("The one that Claude Code chooses");
  expect(modelName({ ...QWEN, from: "bands" })).toBe("By the size of each prompt");
  expect(modelPlace({ ...QWEN, from: "folder" })).toBe("Ollama, from this folder’s settings");
});

it("asks the coding agents once more only by hand, and forgets an older answer that comes later", async () => {
  const answers: ((groups: ModelGroup[]) => void)[] = [];
  const agentModels = vi.fn<Core["agentModels"]>(() => new Promise((resolve) => answers.push(resolve)));
  const models = createModels({ core: { agentModels } as unknown as Core });
  const [first, second] = [models.look(), models.lookAgain()];
  expect(agentModels.mock.calls).toEqual([[false], [true]]);
  answers[1]!(agents);
  await second;
  answers[0]!([]);
  await first;
  await vi.waitFor(() => expect(models.agents()).toEqual(agents));
  expect(models.isAsking()).toBe(false);
});

it("says why the coding agents have no models, when that can't be found out", async () => {
  const agentModels = () => Promise.reject(new Error("The settings can't be read"));
  const models = createModels({ core: { agentModels } as unknown as Core });
  await models.look();
  await vi.waitFor(() => expect(models.agents()[0]?.problem).toBe("The settings can't be read"));
});
