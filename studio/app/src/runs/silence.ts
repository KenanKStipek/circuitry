import type { StepDetail, StepRow } from "../core/core";

/** So long a model may say nothing before anybody is told, as in osi. */
export const NEWS_AFTER_MS = 30_000;

/** `45s`, `2m 10s`, `1h 05m`: it counts on, so it is never rounded up. The same rule as osi's `silence_text`. */
export function silenceText(milliseconds: number): string {
  const seconds = Math.floor(Math.max(milliseconds, 0) / 1000);
  const two = (number: number) => String(number).padStart(2, "0");
  const minutes = Math.floor(seconds / 60);
  if (minutes === 0) return `${seconds}s`;
  return minutes < 60 ? `${minutes}m ${two(seconds % 60)}s` : `${Math.floor(minutes / 60)}h ${two(minutes % 60)}m`;
}

/** How long a step's model has said nothing, `now` milliseconds after the run's start, once that is news. */
export function silenceOf({ status, silent_since }: StepRow, now: number): string | null {
  const isNews = status === "running" && silent_since !== null && now - silent_since >= NEWS_AFTER_MS;
  return isNews ? silenceText(now - silent_since) : null;
}

/** What there is to say about the wait for a model. Of a reply in one piece that is only when the call ends. */
export function aboutWait(row: StepRow, wait: StepDetail["wait"], now: number): string | null {
  if (!wait || wait.about.length === 0 || row.status !== "running") return null;
  const isNews = wait.is_streamed ? silenceOf(row, now) !== null : now - wait.since >= NEWS_AFTER_MS;
  return isNews ? wait.about.join(" ") : null;
}
