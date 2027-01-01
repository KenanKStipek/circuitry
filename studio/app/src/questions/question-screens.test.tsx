import { fireEvent, screen, within } from "@solidjs/testing-library";
import { settle } from "@ui-sdk/core/testing";
import { expect, test, vi } from "vitest";
import type { Core } from "../core/core";
import { askedElsewhere, standInQuestions } from "../core/stand-in-questions";
import { open } from "../test/open-studio";

const noRuns: Core["showRuns"] = async () => {};

/** The Flow of a run of `release.yml`, which waits at its first question. */
async function asked(core: Partial<Core> = {}, address = "yes") {
  const page = await open(`&speed=200&asks=${address}`, core);
  await page.openFolder();
  await page.studio.writing.openFile("release.yml");
  await page.studio.runDocument();
  await settle();
  const isThere = () => expect(document.querySelector(".question-box")).toBeTruthy();
  const start = async () => {
    await page.press("Run");
    await vi.waitFor(isThere);
    await settle();
  };
  return { ...page, start };
}
const pane = () => screen.getByRole("region", { name: /^Question/ });
const radio = (name: RegExp) => within(pane()).getByRole<HTMLInputElement>("radio", { name });
const hasFocus = (within: string) => document.activeElement?.closest(within) != null;
/** Waits for the next question, or for the end of the run. */
const waitFor = async (what: () => void) => {
  await vi.waitFor(what);
  await settle();
};

test("a run is answered in the Flow to its end, by the keys alone", async () => {
  const answers: string[] = [];
  const { studio, start, key } = await asked();
  await start();
  expect(studio.watching.run()!.run.status).toBe("waits");
  expect(document.querySelector(".top .run-state")!.textContent).toMatch(/^\? Waits for You \d+s$/);
  for (let nth = 0; studio.answering.questions().length > 0; nth++) {
    const { id } = studio.answering.questions()[0]!;
    await waitFor(() => expect(studio.answering.opened()?.id).toBe(id));
    // Whoever has answered one has the keys in the next one, too.
    expect(hasFocus(".form"), `the form of question ${nth + 1}`).toBe(true);
    answers.push(id);
    await key("1");
    await key("Enter", { ctrlKey: true });
    await waitFor(() => {
      const isOver = studio.watching.run()!.run.status === "ended";
      const [next] = studio.answering.questions();
      expect(isOver || (next !== undefined && next.id !== id)).toBe(true);
    });
  }
  expect(answers).toHaveLength(3);
  expect(studio.watching.run()!.run.status).toBe("ended");
}, 30_000);

test("a press of the keys sends the answer once", async () => {
  const answer = vi.fn<Core["answer"]>(() => new Promise(() => {}));
  const { start, key } = await asked({ answer });
  await start();
  await key("1");
  await key("Enter", { ctrlKey: true });
  expect(answer).toHaveBeenCalledTimes(1);
  expect(within(pane()).getByRole<HTMLButtonElement>("button", { name: /^Answer/ }).disabled).toBe(true);
});

test("Escape puts it off: the keys leave the form, and the question stays", async () => {
  const putOff = vi.fn<Core["putOff"]>(async () => {});
  const { studio, start, key } = await asked({ putOff });
  await start();
  await key("2");
  await key("Escape");
  expect(putOff).toHaveBeenCalledTimes(1);
  expect(hasFocus(".form")).toBe(false);
  expect(studio.answering.questions()).toHaveLength(1);
  // It is still there, as it was left.
  await key("a");
  expect(hasFocus(".form")).toBe(true);
  expect(radio(/^Change Something/).checked).toBe(true);
});

test("one key leads to the question from every screen, and what was written is still there", async () => {
  const { studio, start, key } = await asked();
  await start();
  await key("2");
  for (const tab of ["runs", "write", "store"] as const) {
    studio.show(tab);
    await settle();
    (document.activeElement as HTMLElement).blur();
    if (tab === "write") expect(screen.getByRole("button", { name: "Waits for You" })).toBeTruthy();
    await key("a");
    await waitFor(() => expect(studio.answering.opened()).toBeTruthy());
    expect([studio.screen(), hasFocus(".form")], tab).toEqual(["flow", true]);
    expect(radio(/^Change Something/).checked).toBe(true);
  }
});

test("a field that an answer makes needed comes at once, and says what it needs only after a try", async () => {
  const { start, key } = await asked();
  await start();
  expect(within(pane()).queryByRole("textbox")).toBeNull();
  await key("2");
  const field = within(pane()).getByRole("textbox", { name: "What should the model change?" });
  expect(within(pane()).queryByText(/needs an answer/)).toBeNull();
  await key("Enter", { ctrlKey: true });
  expect(within(pane()).getByText(/needs an answer/)).toBeTruthy();
  expect([document.activeElement, field.getAttribute("aria-invalid")]).toEqual([field, "true"]);
});

test("the questions of all runs are on top of Runs, and one of a run without files is answered there", async () => {
  const { studio, key } = await open("&asks=all");
  await settle();
  const waiting = screen.getByRole("group", { name: "Waiting for You" });
  const lines = within(waiting).getAllByRole("option");
  expect(lines.map((line) => line.querySelector(".run-name")!.textContent)).toEqual([
    "A trip",
    "Open a pull request with this patch?",
  ]);
  expect(lines[0]!.textContent).toMatch(/quiet-heron.*trip\.yml.*12m0\ds.*fails in (19m5\d|20m00)s/);
  // The keys begin at the first one.
  expect(lines[0]!.getAttribute("aria-selected")).toBe("true");
  await key("ArrowDown");
  await key("Enter");
  expect(pane().textContent).toContain("A model wrote this question, in issue.yml.");
  expect([studio.screen(), hasFocus(".form")]).toEqual(["runs", true]);
  await key("1");
  await key("Enter", { ctrlKey: true });
  await settle();
  expect(document.querySelector(".question-box")).toBeNull();
  expect(studio.answering.questions().map(({ title }) => title)).toEqual(["A trip"]);
  expect(document.activeElement).toBe(screen.getByRole("listbox", { name: "Runs" }));
});

test("a countdown says whether the defaults count or the step fails", async () => {
  // Where the trip goes has no default, and what is done with the patch has one.
  const [trip, patch] = await askedElsewhere();
  const ends_at = new Date(Date.now() + 20 * 60_000).toISOString();
  const withDefaults = { ...patch!, line: { ...patch!.line, countdown: { ends_at, left: 1200, fails: false } } };
  const { studio } = await open("", {
    ...standInQuestions(
      () => [trip!, withDefaults],
      () => {},
    ),
    showRuns: noRuns,
  });
  await settle();
  const waiting = within(screen.getByRole("group", { name: "Waiting for You" })).getAllByRole("option");
  const ends = waiting.map((line) => line.querySelector(".run-end")!.textContent);
  expect(ends).toEqual([expect.stringMatching(/^fails in \d+m\d\ds$/), expect.stringMatching(/^defaults in \d+m\d\ds$/)]);
  const said = async (id: string) => {
    studio.goToQuestion(id);
    await settle();
    return pane().querySelector(".question-countdown")!.textContent;
  };
  expect(await said("elsewhere-1/1")).toMatch(/^Without an answer this step fails in \d+m\d\ds$/);
  expect(await said("elsewhere-2/1")).toMatch(/^Without an answer the defaults count in \d+m\d\ds$/);
});

test("the line of a run that can’t be opened leads to its question", async () => {
  const { studio } = await open("&asks=all");
  await settle();
  const running = screen.getByRole("group", { name: "Running" });
  const line = within(running).getByRole("option", { name: /amber-finch/ });
  expect(line.textContent).toContain("waits for you");
  fireEvent.dblClick(line);
  await settle();
  expect([studio.screen(), studio.answering.opened()?.id]).toEqual(["runs", "elsewhere-2/1"]);
  studio.goToQuestion("elsewhere-1/1");
  await settle();
  expect(studio.answering.opened()?.id).toBe("elsewhere-1/1");
});

test("a question is there also without any run in the list", async () => {
  const all = await askedElsewhere();
  await open("", {
    ...standInQuestions(
      () => all,
      () => {},
    ),
    showRuns: noRuns,
  });
  await settle();
  expect(screen.getByRole("group", { name: "Waiting for You" })).toBeTruthy();
});

test("Runs says why the questions can’t be read", async () => {
  const trouble = "~/.local/state/circuitry/questions can be read by others";
  await open("", { questions: async () => ({ questions: [], answered: [], trouble }), showRuns: noRuns });
  await settle();
  expect(screen.getByText(/The questions of the runs can’t be read/).textContent).toContain(trouble);
});

test("the form of the step that is written can be tried, and nothing is sent", async () => {
  const answer = vi.fn<Core["answer"]>();
  const { studio, startRun, openFolder, key } = await open("&asks=yes", { answer });
  await openFolder();
  await studio.writing.openFile("release.yml");
  await settle();
  studio.writing.select("effects[1]");
  await settle();
  const form = await screen.findByRole("region", { name: "Its Form" });
  within(form)
    .getByRole("radio", { name: /^Change Something/ })
    .focus();
  await key("2");
  const field = within(form).getByRole("textbox", { name: "What should the model change?" });
  // The keys that run a document say here what is still missing.
  await key("Enter", { ctrlKey: true });
  expect(within(form).getByText(/needs an answer/)).toBeTruthy();
  expect(document.activeElement).toBe(field);
  expect([answer.mock.calls, startRun.mock.calls]).toEqual([[], []]);
  await key("Escape");
  expect(hasFocus(".cm-editor")).toBe(true);
  studio.writing.select("effects[0]");
  await settle();
  expect(screen.queryByRole("region", { name: "Its Form" })).toBeNull();
}, 20_000);

/** The Runs screen with three paused runs: `release.yml` of the Studio itself, and two of a terminal. */
async function pausedRuns(core: Partial<Core> = {}) {
  const page = await asked(core, "paused");
  await page.press("Run");
  await vi.waitFor(() => expect(page.studio.watching.run()?.run.status).toBe("paused"));
  await settle();
  return page;
}

test("the answer to a paused run starts it again, and its Flow comes up", async () => {
  const { studio, key } = await pausedRuns();
  expect(document.querySelector(".top .run-state")!.textContent).toMatch(/^\? Paused \d+s$/);
  expect(pane().textContent).toContain("It isn’t running: your answer starts it again.");
  expect(screen.queryByRole("button", { name: /Stop$|Run Again$/ })).toBeNull();
  await key("1");
  await key("Enter", { ctrlKey: true });
  await waitFor(() => expect(studio.watching.run()!.run.id).toBe("release-goes-on"));
  expect(document.querySelector(".top .run-from")!.textContent).toBe("goes on with misty-spruce");
  studio.show("runs");
  await settle();
  const finished = within(screen.getByRole("group", { name: "Finished" }));
  expect(finished.getByText("went on in amber-falcon")).toBeTruthy();
});

test("a paused run is in the list as paused, and one that can’t go on says why before anybody types", async () => {
  const { studio } = await pausedRuns();
  studio.show("runs");
  await settle();
  const waiting = within(screen.getByRole("group", { name: "Waiting for You" })).getAllByRole("option");
  const ends = waiting.map((line) => line.querySelector(".run-end")!.textContent);
  expect(ends).toEqual(["paused, not running", "can’t go on", "paused, not running"]);
  const paused = within(screen.getByRole("group", { name: "Paused" })).getAllByRole("option");
  expect(paused).toHaveLength(3);
  expect(document.querySelector(".top")!.textContent).toContain("? 3 Paused");
  studio.goToQuestion("elsewhere-2/1");
  await settle();
  expect(pane().textContent).toContain("This run can't go on: ~/issue.yml has changed since.");
  expect(pane().querySelector(".form")).toBeNull();
});

test("a paused run is forgotten only after a question", async () => {
  const forgetRun = vi.fn<Core["forgetRun"]>(async () => {});
  const { studio, key, press } = await pausedRuns({ forgetRun });
  studio.show("runs");
  await settle();
  studio.watching.selectLine("elsewhere-1/1");
  await settle();
  await key("x");
  expect(screen.getByRole("dialog").textContent).toContain("What it would have tidied up at its end isn’t done then.");
  await press("Cancel");
  expect(forgetRun).not.toHaveBeenCalled();
  await key("x");
  await press("Forget It");
  expect(forgetRun.mock.calls).toEqual([["elsewhere-1"]]);
});

test("a question of a paused run says which document begins again", async () => {
  const paused = { run_id: "elsewhere-2", cannot_go_on: null, begins_again: ["part.yml"] };
  const [, patch] = await askedElsewhere(true);
  const { studio } = await open("", {
    ...standInQuestions(
      () => [{ ...patch!, line: { ...patch!.line, paused } }],
      () => {},
    ),
    showRuns: noRuns,
  });
  await settle();
  studio.goToQuestion("elsewhere-2/1");
  await settle();
  const says = "part.yml has changed since: it begins again, and asks its questions again.";
  expect(document.body.textContent).toContain(`your answer starts it again. ${says}`);
});

test("an answer whose run doesn’t start is kept, and the run only has to go on", async () => {
  let isAnswered = false;
  const paused = { run_id: "elsewhere-2", cannot_go_on: null, begins_again: [] };
  const [, patch] = await askedElsewhere(true);
  const answered = [{ run: null, run_name: "amber-finch", document: "issue.yml", paused }];
  const goOnWith = vi.fn<Core["goOnWith"]>(async () => "failed");
  let hear: Parameters<Core["onRunNews"]>[0] = () => {};
  const { studio, key } = await open("", {
    ...standInQuestions(
      () => (isAnswered ? [] : [{ ...patch!, line: { ...patch!.line, paused } }]),
      () => {},
    ),
    answer: async () => {
      isAnswered = true;
      hear({ questions: { questions: [], answered, trouble: null } });
      return { not_started: "OPENAI_API_KEY isn't set" };
    },
    onRunNews: async (listener) => void (hear = listener),
    goOnWith,
    showRuns: noRuns,
  });
  await settle();
  studio.goToQuestion("elsewhere-2/1");
  await settle();
  await key("1");
  await key("Enter", { ctrlKey: true });
  await settle();
  expect(screen.getByText(/Your answer is kept, but the run hasn’t started: OPENAI_API_KEY isn't set/)).toBeTruthy();
  const waiting = within(screen.getByRole("group", { name: "Waiting for You" })).getAllByRole("option");
  expect(waiting.map((line) => line.textContent)).toEqual([expect.stringContaining("amber-finch")]);
  expect(goOnWith).not.toHaveBeenCalled();
  await key("g");
  expect(goOnWith.mock.calls).toEqual([["elsewhere-2"]]);
});
