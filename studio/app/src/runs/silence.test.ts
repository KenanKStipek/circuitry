import { expect, it } from "vitest";
import type { StepRow } from "../core/core";
import { recordedMoment } from "../test/recorded-moment";
import { overlayOf } from "./on-document";
import { aboutWait, silenceOf, silenceText } from "./silence";

const REVIEW = "effects[1].then[0].body[1]";

/** `issue` while its second review is thinking, and the review's row. */
async function thinking() {
  const { outline, view } = await recordedMoment("issue", 36_000);
  const row = view.steps.find(({ id }) => id === "prime.triage.fix.iter_1.review")!;
  return { outline, view, row, since: row.silent_since! };
}

it("tells a silence as osi does, and never rounds it up", () => {
  const times = [0, 45_999, 60_000, 130_900, 3_599_999, 3_905_000];
  expect(times.map(silenceText)).toEqual(["0s", "45s", "1m 00s", "2m 10s", "59m 59s", "1h 05m"]);
});

it("is news after half a minute, of a step that runs", async () => {
  const { row, since } = await thinking();
  expect(silenceOf(row, since + 29_999)).toBeNull();
  expect(silenceOf(row, since + 30_000)).toBe("30s");
  // A clock that runs backwards.
  expect(silenceOf(row, since - 40_000)).toBeNull();
  const ended: StepRow = { ...row, status: "cancelled" };
  expect(silenceOf(ended, since + 60_000)).toBeNull();
  expect(silenceOf({ ...row, silent_since: null }, since + 60_000)).toBeNull();
});

it("stands in the drawing in place of what the step was doing, and only its line counts", async () => {
  const { outline, view, since } = await thinking();
  const look = (after: number) => overlayOf(outline, view, since + after).steps[REVIEW]!;
  expect(look(4_000)).toEqual({ status: "running", line: "thinking · 4.0s" });
  expect(look(130_000).line).toBe("nothing for 2m 10s");
  expect(look(131_000).line).toBe("nothing for 2m 11s");
  expect(look(131_000).aloud).toBe(look(130_000).aloud);
});

it("says only when the call ends, of a reply that comes in one piece", async () => {
  const { row, since } = await thinking();
  const about = ["The call ends by itself 10 minutes after its start."];
  const whole = { ...row, silent_since: null };
  expect(aboutWait(whole, { since, is_streamed: false, about }, since + 29_000)).toBeNull();
  expect(aboutWait(whole, { since, is_streamed: false, about }, since + 30_000)).toBe(about[0]);
  // The row is news sooner than the rest: a word has come.
  expect(aboutWait({ ...row, silent_since: since + 29_000 }, { since, is_streamed: true, about }, since + 30_000)).toBeNull();
  expect(aboutWait(row, { since, is_streamed: true, about }, since + 30_000)).toBe(about[0]);
});
