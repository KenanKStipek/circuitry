const DAY_MS = 86_400_000;

/** What day it is, and how far away: `Wednesday, in 2 days`. Nothing for what isn't a day. */
export function dayWords(text: string, now: Date): string {
  const [, year, month, day] = /^(\d{4})-(\d{2})-(\d{2})/.exec(text.trim()) ?? [];
  if (!year) return "";
  // Days are counted in UTC, where all of them are as long.
  const then = new Date(Date.UTC(Number(year), Number(month) - 1, Number(day)));
  if (Number.isNaN(then.getTime()) || then.getUTCDate() !== Number(day)) return "";
  const away = Math.round((then.getTime() - Date.UTC(now.getFullYear(), now.getMonth(), now.getDate())) / DAY_MS);
  const name = then.toLocaleDateString("en", { weekday: "long", timeZone: "UTC" });
  const near: Record<string, string> = { "0": "today", "1": "tomorrow", "-1": "yesterday" };
  return `${name}, ${near[away] ?? (away > 0 ? `in ${away} days` : `${-away} days ago`)}`;
}
