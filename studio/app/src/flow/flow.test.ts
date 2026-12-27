import { describe, expect, it } from "vitest";
import type { Step } from "../core/core";
import { overlayOf } from "../runs/on-document";
import { recordedMoment } from "../test/recorded-moment";
import { recordedRuns } from "../core/stand-in-runs";
import { ifItHadSaid, onTheRecord, quoted, whatElse } from "./decision-words";
import { lanesOf, spanOf, ticksOf, wordsOf } from "./lanes";
import { outlineRows, rowFor } from "./outline-rows";
import { aboutOf, placeOfBar, placeOfStory, stepAt } from "./places";

const FIX = "effects[1].then[0]";
const PLAN = "effects[1].then[1]";
const ASKS = `${PLAN}.effects[0]`;

const rowsAt = async (name: string, now?: number) => {
  const { outline, view } = await recordedMoment(name, now);
  return outlineRows(outline, view, overlayOf(outline, view, now ?? 0));
};
const said = (rows: Awaited<ReturnType<typeof rowsAt>>) =>
  rows.map(
    ({ depth, sign, name, about, time, words }) =>
      `${"  ".repeat(depth)}${[sign, name, about, time || words].filter(Boolean).join(" ")}`,
  );

describe("the outline of a run", () => {
  it("is as in the picture of the end", async () => {
    expect(said(await rowsAt("issue"))).toEqual([
      "✓ goal 0.0s",
      "◆ triage → then 5.4s",
      "  ⟳ fix 3 of 5 55.4s",
      "    ✓ patch 7.6s",
      "    ✓ review 6.0s",
      "  ⟳ follow_up 21.2s",
      "    ✓ changelog_entry 3.1s",
      "    ✓ issue_reply 3.7s",
      "    ✓ release_note 3.5s",
      "  · answer not taken",
    ]);
  });

  it("has a clock for what runs, and no number yet for what waits again", async () => {
    const rows = await rowsAt("issue", 30_000);
    const row = (id: string) => rows.find((row) => row.id === id)!;
    expect(row(`${FIX}.body[0]`)).toMatchObject({ status: "running", since: 22_869, time: "" });
    expect(row(`${FIX}.body[1]`)).toMatchObject({ status: "waiting", since: null, time: "", tokens: "" });
  });

  it("has one row for all of a loop's question and of a reflector's", async () => {
    const rows = await rowsAt("issue");
    expect(rowFor(rows, `${FIX}.while`)).toBe(FIX);
    expect(rowFor(rows, ASKS)).toBe(PLAN);
    expect(rowFor(rows, `${PLAN}/issue_reply`)).toBe(`${PLAN}/issue_reply`);
  });
});

describe("the timeline", () => {
  it("has a lane for each loop and question, also for a loop that is still to come", async () => {
    const { outline, view } = await recordedMoment("issue", 37_500);
    const lanes = lanesOf(view, outline);
    expect(lanes.map(({ name, bars }) => [name, bars.map(({ label }) => label)])).toEqual([
      ["triage", ["bug?"]],
      ["fix", ["patch", "review", "change?", "patch", "review"]],
      ["follow_up", []],
    ]);
  });

  it("puts what overlaps on lines of its own, and only that", async () => {
    const { view, outline } = await recordedMoment("lanes");
    for (const { bars, lines } of lanesOf(view, outline)) {
      expect(Math.max(...bars.map(({ line }) => line)) + 1).toBe(lines);
      for (const one of bars) {
        for (const other of bars) {
          if (one === other || one.line !== other.line) continue;
          expect(one.bar.end! <= other.bar.start || other.bar.end! <= one.bar.start).toBe(true);
        }
      }
    }
    expect(lanesOf(view, outline)[0]!.lines).toBeGreaterThan(1);
  });

  it("grows in steps while the run goes, and ends where the run did", () => {
    const spans = new Set(Array.from({ length: 600 }, (_, second) => spanOf(second * 1000, true)));
    expect(spans.size).toBeLessThan(12);
    for (let second = 0; second < 600; second++) expect(spanOf(second * 1000, true)).toBeGreaterThan(second * 1000);
    expect(spanOf(82_000, false)).toBeLessThan(84_000);
  });

  it("has a scale that can be read at any size", () => {
    expect(ticksOf(84_000, 900).map(({ text }) => text)).toEqual("0 10s 20s 30s 40s 50s 60s 70s 80s".split(" "));
    expect(ticksOf(5_400_000, 700).map(({ text }) => text)).toEqual("0 10m 20m 30m 40m 50m 1h 1h10m 1h20m 1h30m".split(" "));
    expect(ticksOf(300, 500).map(({ text }) => text)[1]).toBe("0.05s");
  });

  it("has the exact times in words", async () => {
    const { outline, view } = await recordedMoment("issue");
    const lanes = lanesOf(view, outline);
    const words = (lane: number, bar: number) => wordsOf(lanes[lane]!.bars[bar]!, view, (at) => `${at}`);
    expect(words(0, 0)).toBe("triage asks · “yes” · 13 to 5372 · 5.4s");
    expect(words(1, 3)).toBe("pass 2 · patch · 22869 to 32037 · 9.2s");
  });
});

describe("what leads to a step", () => {
  it("goes from a bar to its pass, or to the question", async () => {
    const { view } = await recordedMoment("issue");
    const place = (id: string) =>
      placeOfBar(
        view,
        view.timeline.find((bar) => bar.id === id)!,
      );
    expect(place("prime.triage.fix.iter_1.patch@0")).toEqual({ step: `${FIX}.body[0]`, row: "prime.triage.fix.iter_1.patch" });
    expect(place("prime.triage.fix@2?")).toEqual({ step: `${FIX}.while`, row: "prime.triage.fix" });
    expect(place("prime.triage@0?")).toEqual({ step: "effects[1]", row: "prime.triage" });
  });

  it("goes from every line of a story that is about a step to that step", async () => {
    const { outline, view } = await recordedMoment("issue");
    const places = view.story.map((line) => placeOfStory(view, outline, line)?.step ?? null);
    expect(places).toEqual([null, "effects[1]", `${FIX}.while`, `${FIX}.while`, `${FIX}.while`, ASKS, ASKS, null]);
    for (const { last, outline } of Object.values((await recordedRuns()).runs)) {
      // A report of the document itself is about no step.
      const about = last.story.filter(({ row }) => row !== null && row !== "prime");
      expect(about.filter((line) => placeOfStory(last, outline, line) === null)).toEqual([]);
    }
  });

  it("shows a question, a plan once it is written, or a step", async () => {
    const { outline, view } = await recordedMoment("issue", 65_000);
    const row = "prime.triage.follow_up.inner.propose_steps";
    expect(aboutOf(outline, view, { step: `${FIX}.while`, row: "prime.triage.fix" }).kind).toBe("decision");
    expect(aboutOf(outline, view, { step: ASKS, row }).kind).toBe("step");
    const { view: ended } = await recordedMoment("issue");
    expect(aboutOf(outline, ended, { step: ASKS, row })).toMatchObject({
      kind: "plan",
      plans: [{ pass: "plan 1" }, { pass: "plan 2" }],
    });
    expect(aboutOf(outline, ended, { step: `${FIX}.body[0]`, row: "prime.triage.fix.iter_1.patch" }).kind).toBe("step");
  });
});

describe("the words about a decision", () => {
  it("say what would have happened otherwise", async () => {
    const { outline, view } = await recordedMoment("issue");
    const [triage, fix] = view.decisions;
    const step = (id: string): Step => stepAt(outline, id)!;
    expect(ifItHadSaid(fix!.times[2]!, fix!)).toBe("If it had said yes");
    expect(whatElse(fix!, fix!.times[2]!, step(FIX))).toBe(
      "Pass 4 of 5 would have started with patch. After pass 5 the loop stops, whatever the model says.",
    );
    expect(whatElse(fix!, fix!.times[0]!, step(FIX))).toBe("The loop would have ended after 1 pass.");
    expect(whatElse(triage!, triage!.times[0]!, step("effects[1]"))).toBe("The steps of “else” would have run: answer.");
  });

  it("find it on the record", async () => {
    const { view } = await recordedMoment("issue");
    const { steps } = (await recordedRuns()).runs["issue"]!;
    expect(onTheRecord(view.decisions[1]!, steps["prime.triage.fix"]!.record)).toEqual([
      { path: "prime.triage.fix.value.iterations", value: "3" },
      { path: "prime.triage.fix.value.termination.reason", value: "condition_false" },
    ]);
    expect(onTheRecord(view.decisions[0]!, steps["prime.triage"]!.record)).toEqual([
      { path: "prime.triage.value.branch", value: "then" },
    ]);
    expect(onTheRecord(view.decisions[0]!, null)).toEqual([]);
  });

  it("quote what was read without the marks of Markdown", () => {
    expect(quoted("**One change:** pass `flags` to `f`.")).toBe("One change: pass flags to f.");
    expect(quoted("2 ** 3 and a_b__c")).toBe("2 ** 3 and a_b__c");
  });
});
