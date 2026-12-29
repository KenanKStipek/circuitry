/** A model's name without whose it is, for a narrow place: `claude-opus-5-6` of `anthropic/claude-opus-5-6`. */
export const shortName = (model: string) => model.slice(model.lastIndexOf("/") + 1) || model;
