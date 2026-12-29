import { cleanup, fireEvent, render, screen } from "@solidjs/testing-library";
import { settle } from "@ui-sdk/core/testing";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { App } from "../App";
import type { BeforeStart, Core, Theme, TryStep } from "../core/core";
import recordedThemes from "../core/recorded-themes.json";
import { firstSettings, standInCore } from "../core/stand-in-core";
import { recordedTries } from "../core/stand-in-tries";
import { createStudio, StudioContext } from "../studio";

const REVIEW = "prime.triage.fix.iter_1.review";

beforeEach(() => {
  window.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} }) as unknown as MediaQueryList;
});
afterEach(cleanup);

/** The view for trying the review, which is another step here. */
async function tryIt(more: Partial<TryStep>, core: Partial<Core> = {}) {
  const { step } = await recordedTries();
  const standIn = standInCore(new URLSearchParams("platform=linux"));
  const all: Core = { ...standIn, tryStepOf: async () => ({ ...step, ...more }), ...core };
  const studio = createStudio({
    core: all,
    themes: { themes: recordedThemes as Theme[], problems: [], folder: "" },
    settings: firstSettings,
    info: { version: "1", platform: "linux" },
    systemDark: () => true,
  });
  render(() => (
    <StudioContext value={studio}>
      <App core={all} />
    </StudioContext>
  ));
  await settle();
  await studio.openRun("issue");
  await settle();
  studio.watching.selectOnceThere("issue", REVIEW);
  await settle();
  await studio.tryStep();
  await settle();
  const key = async (key: string, init: KeyboardEventInit = {}) => {
    fireEvent.keyDown(document.activeElement ?? document.body, { key, ...init });
    await settle();
  };
  return { studio, key };
}

it("says of a command what it does again, before it does it", async () => {
  const { before_try, step } = await recordedTries();
  const does = { key: "start:1", kind: "does" as const, text: "send does this again: mail -s done team" };
  const beforeTry = vi.fn(async (): Promise<BeforeStart> => ({ ...before_try, notes: [does], asks: [does.key] }));
  const tryStep = vi.fn<Core["tryStep"]>(async () => "try-1");
  const as_it_ran = { ...step.as_it_ran, provider: "shell", model: null, line: "shell", question: null };
  const tool = { kind: "tool", names: ["send"], prompt: null, no_prompt: null, as_it_ran };
  const { studio, key } = await tryIt(tool, { beforeTry, tryStep });
  expect(studio.screen()).toBe("try");
  expect(screen.getByText(/send is no prompt\. A try runs it again as it is/)).toBeTruthy();
  expect(screen.queryByRole("button", { name: "Keep This Prompt" })).toBeNull();
  // There is no model to change, and no question after it.
  expect(screen.queryByRole("button", { name: /Add a Model/ })).toBeNull();
  expect(screen.getByText("only this step runs. The rest of the document waits.")).toBeTruthy();
  await key("Enter", { ctrlKey: true });
  expect(screen.getByRole("dialog").textContent).toContain("send does this again: mail -s done team");
  expect(tryStep).not.toHaveBeenCalled();
  fireEvent.click(screen.getByRole("button", { name: "Allow and Try" }));
  await settle();
  expect(tryStep.mock.calls[0]![3].allow).toEqual(["start:1"]);
});

it("says why a prompt can't be changed, and tries it as it is", async () => {
  const no_prompt = "The run finds the file of this prompt itself, so there is no text to change here";
  await tryIt({ prompt: null, no_prompt });
  expect(screen.getByText(no_prompt)).toBeTruthy();
});

it("says why a prompt can't be kept, and changes nothing", async () => {
  const why = "This step is written in learn/review, which belongs to a library";
  const { studio } = await tryIt({}, { keep: async () => Promise.reject(new Error(why)) });
  studio.trying.setText("Another one");
  await settle();
  fireEvent.click(screen.getAllByRole("button", { name: /Keep This Prompt/ })[0]!);
  await screen.findByText(why);
  expect(studio.writing.open()).toEqual([]);
});

it("stays where it is for a step that can't be tried", async () => {
  const cannot = "The text of the document that ran isn't there any more";
  const { studio } = await tryIt({ cannot });
  expect(studio.screen()).toBe("flow");
  await screen.findByText(cannot);
});
