/** How long something took: `5.3s`, `1m22s`. The same rule as the core's `time_text`, for what still runs. */
export function timeText(milliseconds: number): string {
  const seconds = Math.max(milliseconds, 0) / 1000;
  const tenths = Math.round(seconds * 10);
  if (tenths < 600) return `${Math.floor(tenths / 10)}.${tenths % 10}s`;
  const two = (number: number) => String(number).padStart(2, "0");
  const whole = Math.round(seconds);
  if (whole < 3600) return `${Math.floor(whole / 60)}m${two(whole % 60)}s`;
  const minutes = Math.round(seconds / 60);
  if (minutes < 1440) return `${Math.floor(minutes / 60)}h${two(minutes % 60)}m`;
  const hours = Math.round(seconds / 3600);
  return `${Math.floor(hours / 24)}d${two(hours % 24)}h`;
}

/** The computer's own clock: `13:10:21`. */
export const clockText = (at: number): string => new Date(at).toTimeString().slice(0, 8);
