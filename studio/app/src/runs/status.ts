import type { RunStatus } from "../core/core";

/** Each status of a run with its sign, its word and the class of its color, never the color alone. */
export const RUN_STATUS: Record<RunStatus, { sign: string; word: string; look: string }> = {
  starting: { sign: "●", word: "Starting", look: "is-running" },
  running: { sign: "●", word: "Running", look: "is-running" },
  waits: { sign: "?", word: "Waits for You", look: "is-waiting" },
  paused: { sign: "?", word: "Paused", look: "is-waiting" },
  stopping: { sign: "●", word: "Stopping", look: "is-running" },
  ended: { sign: "✓", word: "Ended", look: "is-done" },
  failed: { sign: "✗", word: "Failed", look: "is-failed" },
  stopped: { sign: "■", word: "Stopped", look: "is-stopped" },
  lost: { sign: "✗", word: "Lost", look: "is-failed" },
  went_on: { sign: "■", word: "Went On", look: "is-stopped" },
};
