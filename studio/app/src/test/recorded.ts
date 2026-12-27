import type { Inspection } from "../core/core";
import documents from "../core/recorded-documents.json";
import edits from "../core/recorded-edits.json";

type Recorded = { name: string; text: string; inspection: Inspection };

/** What the core says of a bundled document, of one from `tests/drawings`, or of an edit of `issue`. */
export function recorded(name: string): Recorded {
  const found = ([...documents, ...edits] as unknown as Recorded[]).find((document) => document.name === name);
  if (!found) throw new Error(`Nothing is recorded of ${name}`);
  return found;
}
