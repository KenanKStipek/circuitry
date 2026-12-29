import type { RunModel } from "../core/core";

/** The model that the person's own settings name, on this computer. */
export const QWEN: RunModel = {
  provider: "ollama",
  model: "qwen4",
  name: "qwen4",
  through: "Ollama",
  thinking: null,
  takes_thinking: false,
  from: "settings",
  is_here: true,
  leaves: null,
  own_steps: 0,
};
