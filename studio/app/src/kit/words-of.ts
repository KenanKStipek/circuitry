import { visible } from "./quoted";

/** What an error says: the core's are plain text, and the page's own are errors. Names of a document can be in it. */
export const wordsOf = (error: unknown) =>
  String(error instanceof Error ? error.message : error)
    .split("\n")
    .map(visible)
    .join("\n");
