import { CompletionContext } from "@codemirror/autocomplete";
import { expect, it } from "vitest";
import type { LastRun } from "../core/core";
import { recordedRuns } from "../core/stand-in-runs";
import { recorded } from "../test/recorded";
import { completions } from "./completion";
import { editorFor } from "./editor";
import { setInspection } from "./found";
import { lastOf } from "./last-run";
import { allSteps } from "./steps";

const REVIEW = "effects[1].then[0].body[1]";

it("finds what a step did, in every recorded run", async () => {
  const { runs } = await recordedRuns();
  for (const [name, { outline, did }] of Object.entries(runs)) {
    const last: LastRun = { id: name, is_going: false, steps: did };
    const found = allSteps(outline.steps).flatMap(({ step }) => lastOf(last, step)?.step ?? []);
    // A step that a model wrote isn't in the document.
    expect(found.toSorted(), name).toEqual(
      did
        .map(({ step }) => step)
        .filter((id) => !id.includes("/"))
        .toSorted(),
    );
  }
});

it("says nothing of a step where another one is now", async () => {
  const { issue } = (await recordedRuns()).runs;
  const last: LastRun = { id: "issue", is_going: false, steps: issue!.did };
  const { step } = allSteps(issue!.outline.steps).find(({ step }) => step.document_path === REVIEW)!;
  expect(lastOf(last, step)?.lines).toEqual(["3 passes · 21.1s", "13.4 kt · $0.05"]);
  expect(lastOf(last, { ...step, name: { ...step.name!, text: "critique" } })).toBeUndefined();
  expect(lastOf(last, { ...step, kind: "tool" })).toBeUndefined();
  expect(lastOf(null, step)).toBeUndefined();
});

it("is beside the path that one can write", async () => {
  const { issue } = (await recordedRuns()).runs;
  const { text, inspection } = recorded("issue");
  const parts = { vocabulary: () => ({}), inspection: () => inspection, lastRun: () => null, onGoTo: () => {} };
  const state = editorFor("issue.yml", "document", text, parts).update({
    effects: setInspection.of({ inspection, settled: true }),
  }).state;
  const place = text.indexOf("{{prime.patch.value}}") + 2;
  const details = (lastRun: LastRun | null) => {
    const found = completions(
      () => ({}),
      () => inspection,
      () => lastRun,
    )(new CompletionContext(state, place, true));
    return Object.fromEntries(found!.options.map(({ label, detail }) => [label, detail]));
  };
  expect(details(null)["prime.patch.value"]).toBe("prompt");
  const held = details({ id: "issue", is_going: false, steps: issue!.did })["prime.patch.value"];
  expect(held).toMatch(/^import re import pytest .{10,}…$/);
});
