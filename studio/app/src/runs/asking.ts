/**
 * Asks the core for one thing after the other: while an answer is awaited only the last wish is kept, so that
 * news that come fast don't pile up questions. `take` hears only what is still wanted.
 */
export function createAsking<K, T>(
  ask: (key: K) => Promise<T>,
  take: (answer: T, key: K) => void,
  failed: (error: unknown) => void,
) {
  let wish: { key: K } | null = null;
  let current: K | null = null;
  let isBusy = false;
  const go = async () => {
    while (wish) {
      const { key } = wish;
      wish = null;
      try {
        const answer = await ask(key);
        if (current === key) take(answer, key);
      } catch (error) {
        if (current === key) failed(error);
      }
    }
    isBusy = false;
  };
  return {
    /** The same key again asks anew. */
    want(key: K) {
      current = key;
      wish = { key };
      if (isBusy) return;
      isBusy = true;
      void go();
    },
    drop() {
      current = null;
      wish = null;
    },
  };
}
