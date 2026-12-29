import { expect, test } from "vitest";
import { timeText } from "../runs/clock";
import { waitText } from "./wait-text";

test("a wait has whole seconds, and from a minute on the words of every other time", () => {
  expect([-300, 0, 12_400, 59_700].map(waitText)).toEqual(["0s", "0s", "12s", "1m00s"]);
  for (const time of [60_000, 191_400, 191_900, 3_599_700, 5_000_000]) expect(waitText(time)).toBe(timeText(time));
});
