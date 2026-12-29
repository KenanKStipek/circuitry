import { timeText } from "../runs/clock";

/** How long somebody was waited for, in whole seconds, rounded as every other time: `12s`, `3m12s`. */
export const waitText = (milliseconds: number): string =>
  timeText(Math.max(Math.round(milliseconds / 1000), 0) * 1000).replace(".0s", "s");
