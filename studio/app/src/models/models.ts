import { createSignal } from "solid-js";
import type { Core, ModelGroup, ModelList, NamedModel } from "../core/core";
import { wordsOf } from "../kit/words-of";
import { splitLevel } from "./words";

/** A model that can be chosen, as a line of the list. */
export type ModelRow = NamedModel & {
  key: string;
  /** The adapter in words, `Ollama`. */
  through: string;
  /** A level of thinking can be put behind its name. */
  thinks: boolean;
  /** Its name was typed, and nothing says that there is such a model. */
  isTyped: boolean;
};
export type RowGroup = { name: string; rows: ModelRow[]; problem: string | null };

/** An address inside the page: it has no spaces. */
export const keyOf = ({ provider, model }: NamedModel) => `${encodeURIComponent(provider)}/${encodeURIComponent(model)}`;

/** Whether a word in *text* begins with *part*. */
function beginsAWord(text: string, part: string): boolean {
  for (let at = text.indexOf(part); at >= 0; at = text.indexOf(part, at + 1)) {
    if (at === 0 || !/[\p{L}\p{N}]/u.test(text[at - 1]!)) return true;
  }
  return false;
}

/**
 * What the list shows for what was typed: each group with the models that have all of its words in them, and at
 * the end the typed name itself, for each adapter. Nothing is there twice: the first group has it.
 */
export function groupsFor(list: ModelList, agents: ModelGroup[], current: NamedModel | null, typed: string): RowGroup[] {
  const words = typed.toLowerCase().split(/\s+/).filter(Boolean);
  const thinks = new Set(agents.flatMap(({ models }) => models.filter((model) => model.thinks).map(keyOf)));
  const wordFor = (provider: string) => list.adapters.find((adapter) => adapter.provider === provider)?.word ?? provider;
  const seen = new Set<string>();
  const row = ({ provider, model, through }: NamedModel & { through: string }, isTyped = false): ModelRow => {
    const key = keyOf({ provider, model });
    const canThink = isTyped ? provider === "pi" && splitLevel({ provider, model }).level === null : thinks.has(key);
    return { provider, model, through, key, thinks: canThink, isTyped };
  };
  const isNew = ({ key }: ModelRow) => !seen.has(key) && Boolean(seen.add(key));
  const groups = [...list.groups, ...agents].map(({ name, models, problem }) => ({
    name,
    rows: models.map((model) => row(model)).filter(isNew),
    problem,
  }));
  if (current) {
    const model = splitLevel(current).name;
    const own = { ...row({ ...current, model, through: wordFor(current.provider) }), thinks: current.provider === "pi" };
    if (isNew(own)) groups.unshift({ name: "Chosen Now", rows: [own], problem: null });
  }
  const has = ({ provider, model, through }: ModelRow) => {
    const [name, adapter] = [model.toLowerCase(), `${provider} ${through}`.toLowerCase()];
    // Of an adapter only the start of a word counts, or `llama` would find every model of Ollama.
    return words.every((word) => name.includes(word) || beginsAWord(adapter, word));
  };
  const found = groups.map((group) => ({ ...group, rows: group.rows.filter(has) }));
  const name = typed.trim();
  // A name has no spaces: what has some are words to search for.
  if (name && !/\s/.test(name)) {
    const named = list.adapters.map(({ provider, word }) => row({ provider, model: name, through: word }, true));
    found.push({ name: "Another Name", rows: named.filter(isNew), problem: null });
  }
  return found.filter(({ rows, problem }) => rows.length > 0 || problem !== null);
}

export type ModelsStart = { core: Core };

/** What the coding agents on this computer have: they are asked once, in the background, for that takes seconds. */
export function createModels({ core }: ModelsStart) {
  const [agents, setAgents] = createSignal<ModelGroup[]>([]);
  const [isAsking, setIsAsking] = createSignal(false);
  /** Counts the questions: the answer to an older one changes nothing. */
  let asked = 0;
  const ask = async (again: boolean) => {
    const mine = ++asked;
    setIsAsking(true);
    const failed = (error: unknown): ModelGroup[] => [
      { name: "Through pi and Claude Code", models: [], problem: wordsOf(error) },
    ];
    const found = await core.agentModels(again).catch(failed);
    if (mine !== asked) return;
    setAgents(found);
    setIsAsking(false);
  };
  return { agents, isAsking, look: () => ask(false), lookAgain: () => ask(true) };
}
