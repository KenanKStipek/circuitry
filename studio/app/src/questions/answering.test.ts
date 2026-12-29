import { flush } from "solid-js";
import { beforeEach, expect, test, vi } from "vitest";
import type { Became, Core, Questions } from "../core/core";
import { askedElsewhere, standInQuestions, type StandInQuestion } from "../core/stand-in-questions";
import { createAnswering, goneText } from "./answering";

const TRIP = "elsewhere-1/1";
const ISSUE = "elsewhere-2/1";

let open: StandInQuestion[];
beforeEach(async () => void (open = await askedElsewhere()));

const settled = async () => {
  for (let turn = 0; turn < 10; turn++) await Promise.resolve();
  flush();
};

async function begin(core: Partial<Core> = {}) {
  const failed = vi.fn<(error: unknown) => void>();
  const say = vi.fn<(text: string) => void>();
  const asks = {
    ...standInQuestions(
      () => open,
      () => {},
    ),
    ...core,
  } as Core;
  const answering = createAnswering({ core: asks, failed, say });
  const hear = async (lines = open.map(({ line }) => line)) => {
    const all: Questions = { questions: lines, trouble: null };
    answering.hear(all);
    await settled();
  };
  const goes = async (id: string) => {
    open = open.filter(({ line }) => line.id !== id);
    await hear();
  };
  const show = async (id: string | null) => {
    answering.show(id);
    await settled();
  };
  await hear();
  return { answering, failed, say, hear, goes, show };
}

/** Writes a title into the form of the pull request. */
const writeTitle = (answering: ReturnType<typeof createAnswering>, text = "Mine") => {
  answering.opened()!.state.change(1, { text });
  flush();
};
const titleIn = (answering: ReturnType<typeof createAnswering>) => answering.opened()?.state.draft()[1]?.text;

test("keeps what is written while another question is shown", async () => {
  const { answering, show } = await begin();
  await show(ISSUE);
  writeTitle(answering);
  await show(TRIP);
  expect(answering.opened()?.id).toBe(TRIP);
  await show(ISSUE);
  expect(titleIn(answering)).toBe("Mine");
  await show(null);
  expect(answering.opened()).toBeNull();
  await show(ISSUE);
  expect(titleIn(answering)).toBe("Mine");
});

test("a question that goes while somebody writes says why, and what was written stays until it is closed", async () => {
  const whatBecameOf = async (): Promise<Became> => ({ answered: "in the terminal" });
  const { answering, goes, show, say } = await begin({ whatBecameOf });
  await show(ISSUE);
  writeTitle(answering);
  await goes(ISSUE);
  expect(goneText(answering.opened()!.gone()!)).toBe("Somebody has answered in the terminal");
  expect(titleIn(answering)).toBe("Mine");
  expect(say).not.toHaveBeenCalled();
  expect(answering.canShow(ISSUE)).toBe(true);
  answering.close(ISSUE);
  await settled();
  expect([answering.opened(), answering.canShow(ISSUE)]).toEqual([null, false]);
});

test("a question that goes before anything is written takes its form with it, and it is said once", async () => {
  const whatBecameOf = async (): Promise<Became> => ({ over: "stopped" });
  const { answering, goes, show, say } = await begin({ whatBecameOf });
  await show(TRIP);
  await show(ISSUE);
  await goes(ISSUE);
  expect(answering.opened()).toBeNull();
  // The other one wasn't on the page.
  await goes(TRIP);
  expect(say.mock.calls).toEqual([["The run was stopped"]]);
});

test("an answer that is taken takes the question away, before the news of it and after", async () => {
  const { answering, hear, show, say } = await begin();
  await show(ISSUE);
  answering.opened()!.state.choose(0, 0);
  await answering.send();
  await settled();
  expect(answering.questions().map(({ id }) => id)).toEqual([TRIP]);
  expect(answering.opened()).toBeNull();
  // News that were on their way still have it.
  await hear();
  expect(answering.questions().map(({ id }) => id)).toEqual([TRIP]);
  await hear([]);
  expect(say).not.toHaveBeenCalled();
});

test("nothing is sent while something is missing", async () => {
  const answer = vi.fn<Core["answer"]>(async () => "taken");
  const { answering, show } = await begin({ answer });
  await show(TRIP);
  await answering.send();
  flush();
  expect(answer).not.toHaveBeenCalled();
  expect(answering.opened()?.state.problem(0)).toBe("needs an answer");
});

test("a second press while an answer is on its way sends nothing", async () => {
  let taken: (how: "taken") => void = () => {};
  const answer = vi.fn<Core["answer"]>(() => new Promise((done) => (taken = done)));
  const { answering, show } = await begin({ answer });
  await show(ISSUE);
  answering.opened()!.state.choose(0, 0);
  const both = [answering.send(), answering.send()];
  await settled();
  expect(answering.opened()?.sent()).toBe("sending");
  taken("taken");
  await Promise.all(both);
  expect(answer).toHaveBeenCalledTimes(1);
});

test("an answer that the run hasn’t looked at yet stays, and goes with its question without a word", async () => {
  const { answering, goes, show, say } = await begin({ answer: async () => "waits" });
  await show(ISSUE);
  answering.opened()!.state.choose(0, 0);
  await answering.send();
  await settled();
  expect(answering.opened()?.sent()).toBe("waits");
  await goes(ISSUE);
  expect(answering.opened()).toBeNull();
  expect(say).not.toHaveBeenCalled();
});

test("an answer that the run refuses is back in the form with the reasons, and can be changed", async () => {
  const wrong = { asked: [true, true], problems: [{ field: 1, message: "is taken already" }] };
  const answer = vi.fn<Core["answer"]>(async () => ({ wrong }));
  const { answering, show } = await begin({ answer });
  await show(ISSUE);
  answering.opened()!.state.choose(0, 0);
  await answering.send();
  flush();
  const { state, sent } = answering.opened()!;
  expect([sent(), state.problem(1), state.toField()]).toEqual(["no", "is taken already", { field: 1 }]);
  writeTitle(answering, "Another");
  answer.mockResolvedValue("taken");
  await answering.send();
  await settled();
  expect(answer.mock.calls[1]![1][1]!.text).toBe("Another");
  expect(answering.opened()).toBeNull();
});

test("an answer that came too late says who was first", async () => {
  const { answering, goes, show } = await begin({ answer: async () => ({ too_late: { answered: "with cof answer" } }) });
  await show(ISSUE);
  answering.opened()!.state.choose(0, 0);
  await answering.send();
  flush();
  expect(goneText(answering.opened()!.gone()!)).toBe("Somebody has answered with cof answer");
  // The news come later, and change nothing about it.
  await goes(ISSUE);
  expect(goneText(answering.opened()!.gone()!)).toBe("Somebody has answered with cof answer");
});

test("a failed answer is said, and can be sent again", async () => {
  const answer = vi.fn<Core["answer"]>(async () => Promise.reject(new Error("The disk is full")));
  const { answering, show, failed } = await begin({ answer });
  await show(ISSUE);
  answering.opened()!.state.choose(0, 0);
  await answering.send();
  flush();
  expect(failed).toHaveBeenCalledTimes(1);
  expect(answering.opened()?.sent()).toBe("no");
  answer.mockResolvedValue("taken");
  await answering.send();
  await settled();
  expect(answering.opened()).toBeNull();
});

test("Later keeps what was written first, and then lets the countdown go on", async () => {
  const order: string[] = [];
  const stand = standInQuestions(
    () => open,
    () => {},
  );
  const { answering, show } = await begin({
    writeAnswer: (id, draft) => {
      order.push("write");
      return stand.writeAnswer(id, draft);
    },
    putOff: async () => void order.push("put off"),
  });
  await show(ISSUE);
  answering.opened()!.state.change(1, { text: "Mine" }, true);
  answering.later();
  await settled();
  expect(order).toEqual(["write", "put off"]);
});

test("a question that this version can’t show says so", async () => {
  const question = async () => Promise.reject(new Error("This question is of a newer version"));
  const { answering, show } = await begin({ question });
  await show(ISSUE);
  expect(answering.refused()).toEqual({ id: ISSUE, words: "This question is of a newer version" });
  await show(null);
  expect(answering.refused()).toBeNull();
});
