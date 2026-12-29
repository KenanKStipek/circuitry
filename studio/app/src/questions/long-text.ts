/** So much of a long text is shown at first. */
const LINES = 8;
const CHARACTERS = 1200;
/** A text that is longer than this is shown as it is: as Markdown it would be thousands of paragraphs. */
const MOST_MARKDOWN = 20_000;

/** The beginning of a long text, and what is said of the rest. `said` is null if it is all there. */
export function beginningOf(text: string): { text: string; said: string | null } {
  const lines = text.trimEnd().split("\n");
  const first = lines.slice(0, lines.length > LINES + 3 ? LINES : lines.length).join("\n");
  if (first.length > CHARACTERS + 300) {
    return {
      text: first.slice(0, CHARACTERS),
      said: `The first ${CHARACTERS} of ${text.length.toLocaleString("en")} characters`,
    };
  }
  return { text: first, said: lines.length > LINES + 3 ? `${LINES} of ${lines.length.toLocaleString("en")} lines` : null };
}

/**
 * Whether a text is shown as it is, with its line breaks, and not as Markdown: a file of code or a patch. Code that
 * a document puts between ``` is Markdown.
 */
export function isPlain(text: string): boolean {
  if (text.length > MOST_MARKDOWN) return true;
  if (/^(diff --git |@@ -|--- a\/)/m.test(text)) return true;
  if (/^\s*(```|~~~)/m.test(text)) return false;
  const lines = text.split("\n");
  const isIndented = lines.some((line, at) => {
    if (!/^( {4}|\t)\s*\S/.test(line)) return false;
    const before = lines.slice(0, at).findLast((line) => /^\S/.test(line));
    return before !== undefined && !/^([-*+]|\d+[.)])\s/.test(before);
  });
  if (isIndented) return true;
  // Several lines of their own that Markdown would make one of.
  return isLines(text);
}

/** Short lines, one below the other, with nothing between them: names, numbers, `key: value`. */
const isLines = (text: string) => {
  const lines = text.trim().split("\n");
  return (
    lines.length > 2 && lines.every((line) => line.trim() !== "" && line.length < 60 && !/^\s*([-*+#>|]|\d+[.)])/.test(line))
  );
};
