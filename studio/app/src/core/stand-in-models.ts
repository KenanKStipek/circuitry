import type { Core, ModelGroup, ModelList, NamedModel, OnlyInCof, RunModel } from "./core";

type Choice = ModelGroup["models"][number];
type Models = Pick<Core, "models" | "agentModels" | "runModel" | "chooseModel">;

const WORDS: Record<string, string> = { ollama: "Ollama", pi: "pi", claude_code: "Claude Code", openai: "OpenAI" };
const LEVEL = /^(.+):(off|minimal|low|medium|high|xhigh|max)$/;

const choice = (provider: string, model: string, thinks = false): Choice => {
  const is_here = provider === "ollama";
  const line = `${provider} / ${model}${is_here ? ", on this Mac" : ""}`;
  return { provider, model, line, through: WORDS[provider] ?? provider, is_here, thinks };
};
const PI: [string, boolean][] = [
  ["anthropic/claude-haiku-5-5", true],
  ["anthropic/claude-opus-5-6", true],
  ["anthropic/claude-sonnet-5-5", true],
  ["google/gemini-4-flash", true],
  ["groq/llama-4-scout", false],
  ["openai/gpt-6", true],
  ["openai/gpt-6-mini", true],
];
const AGENTS: ModelGroup[] = [
  { name: "Through pi", models: PI.map(([model, thinks]) => choice("pi", model, thinks)), problem: null },
  { name: "Through Claude Code", models: ["fable", "opus", "sonnet"].map((name) => choice("claude_code", name)), problem: null },
];

export interface ModelsAround {
  address: URLSearchParams;
  /** What only cof has, whatever the model is. */
  unsupported: OnlyInCof[];
  /** The Studio's own default. */
  own: () => Promise<NamedModel | null>;
  /** The groups for a try in a run. */
  ofRun: (run: string) => Promise<ModelGroup[]>;
  /** Whether a run was started here. */
  hasRun: () => boolean;
}

/**
 * Stands in for the models that there are. The general settings name `qwen4` of Ollama. With `?ollama=off` that isn't
 * running, with `?folder=pi` the open folder's settings name a model of pi, with `?steps=2` so many steps name their
 * own, with `?agents=slow` the coding agents never answer, and with `?leaves=yes` the document ran only on this computer so far.
 */
export function standInModels({ address, own, ofRun, hasRun, unsupported }: ModelsAround): Models {
  const chosen = new Map<string, NamedModel>();

  const modelOf = ({ provider, model }: NamedModel, from: RunModel["from"]): RunModel => {
    const takes_thinking = provider === "pi";
    const [, name, thinking] = (takes_thinking && LEVEL.exec(model)) || [null, model, null];
    const [is_here, through] = [provider === "ollama", WORDS[provider] ?? provider];
    const whose = takes_thinking ? (name!.startsWith("anthropic/") ? "Anthropic" : name!.split("/")[0]) : "Anthropic";
    const leaves = address.has("leaves") && !is_here && !hasRun() ? `Its prompts go to ${whose}, through ${through}` : null;
    const own_steps = Number(address.get("steps") ?? 0);
    return {
      provider,
      model,
      name: name!,
      through,
      thinking: thinking ?? null,
      takes_thinking,
      from,
      is_here,
      leaves,
      own_steps,
    };
  };
  const general = () => modelOf({ provider: "ollama", model: "qwen4" }, "settings");
  const otherwise = async () => {
    if (address.get("folder") === "pi") return modelOf({ provider: "pi", model: "anthropic/claude-opus-5-6:medium" }, "folder");
    const its = await own();
    return its ? modelOf(its, "studio") : general();
  };
  const runModel = async (document: string) => {
    const its = chosen.get(document);
    return its ? modelOf(its, "choice") : otherwise();
  };
  const adapters: ModelList["adapters"] = Object.entries(WORDS).map(([provider, word]) => ({ provider, word }));

  return {
    async models(of) {
      const isOff = address.get("ollama") === "off";
      const here = isOff ? [] : ["molmo3:8b", "qwen4"].map((name) => choice("ollama", name));
      const groups = [{ name: "On This Mac", models: here, problem: isOff ? "Ollama isn’t running" : null }];
      if (of && "run" in of) return { groups: await ofRun(of.run), adapters, otherwise: null };
      return { groups, adapters, otherwise: of ? await otherwise() : general() };
    },
    agentModels: async () => (address.get("agents") === "slow" ? new Promise(() => {}) : AGENTS),
    runModel,
    async chooseModel(document, model) {
      if (model) chosen.set(document, model);
      else chosen.delete(document);
      return { model: await runModel(document), unsupported };
    },
  };
}
