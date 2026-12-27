/** What an error says: the core's are plain text, and the page's own are errors. */
export const wordsOf = (error: unknown) => String(error instanceof Error ? error.message : error);
