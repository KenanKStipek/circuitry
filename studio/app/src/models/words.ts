import type { NamedModel, RunModel } from "../core/core";

/** The levels of thinking that a model of pi can have behind its name (`models.rs`, `THINKING`). */
export const LEVELS = ["off", "minimal", "low", "medium", "high", "xhigh", "max"] as const;
export type Level = (typeof LEVELS)[number];

const isLevel = (text: string): text is Level => (LEVELS as readonly string[]).includes(text);

/** The name of a model without the level of thinking behind it, and that level: only pi's have one there. */
export function splitLevel({ provider, model }: NamedModel): { name: string; level: Level | null } {
  const at = model.lastIndexOf(":");
  const level = model.slice(at + 1);
  return provider === "pi" && at > 0 && isLevel(level) ? { name: model.slice(0, at), level } : { name: model, level: null };
}

const FROM: Record<RunModel["from"], string> = {
  choice: "your choice for this document",
  document: "from the document",
  folder: "from this folder’s settings",
  environment: "from the environment, CIRCUITRY_MODEL",
  studio: "from the Studio’s settings",
  settings: "from your settings",
  bands: "from the settings",
  usual: "the usual one",
};

/** `claude-opus-5-6 · medium`: how much it thinks is part of it, for the highest level can take minutes for one reply. */
export function modelName({ name, through, thinking, takes_thinking, from }: RunModel): string {
  if (from === "bands") return "By the size of each prompt";
  if (name === null) return through ? `The one that ${through} chooses` : "None";
  if (!takes_thinking) return name;
  // Nothing says whether this model can think at all.
  return `${name} · ${thinking ?? "thinking not set"}`;
}

/** `pi, from this folder’s settings` */
export const modelPlace = ({ through, from }: RunModel): string => [through, FROM[from]].filter(Boolean).join(", ");

/** `qwen4 · Ollama`, where there is only room for this. */
export const modelInShort = (model: RunModel): string => [modelName(model), model.through].filter(Boolean).join(" · ");
