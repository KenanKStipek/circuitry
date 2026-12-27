import type { Overlay, StepLook } from "./overlay";

/**
 * Moments of one run of the document `issue` (`studio-core/tests/drawings/issue.yml`), as the
 * pictures in `studio/design` show them. For the drawing's page and its tests.
 */
export type Moment = "review" | "plan" | "ended";

const FIX = "effects[1].then[0]";
const PLAN = "effects[1].then[1]";
const done = (line: string): StepLook => ({ status: "done", line });
const before: Overlay["steps"] = {
  "effects[0]": { status: "done" },
  "effects[1]": { status: "done", line: "triage · 5.4s", answer: "yes" },
  "effects[1].else[0]": { status: "not-taken" },
  "effects[1].else[0].effects[0]": { status: "not-taken" },
};
const fixed: Overlay["steps"] = {
  ...before,
  [FIX]: { status: "done" },
  [`${FIX}.body[0]`]: done("7.6s · 5.1 kt"),
  [`${FIX}.body[1]`]: done("6.0s · 4.4 kt"),
  [`${FIX}.while`]: { status: "done", answer: "no" },
};
const written = {
  [PLAN]: ["changelog_entry", "issue_reply", "release_note"].map((name) => ({ id: `${PLAN}/${name}`, kind: "prompt", name })),
};

export const EXAMPLE_RUNS: Record<Moment, Overlay> = {
  review: {
    steps: {
      ...before,
      [FIX]: { status: "running" },
      [`${FIX}.body[0]`]: done("9.2s · 5.1 kt"),
      [`${FIX}.body[1]`]: { status: "running", line: "writing · 5.5s" },
    },
    passes: { [FIX]: { now: 2, of: 5, word: "pass" } },
    written: {},
  },
  plan: {
    steps: {
      ...fixed,
      [PLAN]: { status: "running" },
      [`${PLAN}.effects[0]`]: { status: "done" },
      [`${PLAN}/changelog_entry`]: { status: "running", line: "thinking · 1.9s" },
      [`${PLAN}/issue_reply`]: { status: "waiting", line: "checked" },
      [`${PLAN}/release_note`]: { status: "waiting", line: "checked" },
    },
    passes: { [FIX]: { now: 3, of: 5, word: "pass" }, [PLAN]: { now: 1, of: 3, word: "plan" } },
    written,
  },
  ended: {
    steps: {
      ...fixed,
      [PLAN]: { status: "done" },
      [`${PLAN}.effects[0]`]: { status: "done", answer: "done" },
      [`${PLAN}/changelog_entry`]: done("3.1s · 3.9 kt"),
      [`${PLAN}/issue_reply`]: done("3.7s · 3.9 kt"),
      [`${PLAN}/release_note`]: done("3.5s · 3.8 kt"),
    },
    passes: { [FIX]: { now: 3, of: 5, word: "pass" }, [PLAN]: { now: 2, of: 3, word: "plan" } },
    written,
  },
};
