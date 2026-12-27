import { expect, it } from "vitest";
import { recordedRuns } from "../core/stand-in-runs";
import { timeText } from "./clock";

it("tells times as the core does", async () => {
  const { times } = await recordedRuns();
  expect(times.length).toBeGreaterThan(20);
  expect(times.map(([time]) => [time, timeText(time)])).toEqual(times);
});
