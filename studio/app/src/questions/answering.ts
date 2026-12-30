import { createSignal } from "solid-js";
import type { AnsweredRun, Became, Core, OpenedQuestion, Questions, RunStatus } from "../core/core";
import { wordsOf } from "../kit/words-of";
import { createFormState, type FormState } from "./form-state";

export type QuestionLine = Questions["questions"][number];

/** A question whose form is, or was, on the page. */
export type Answering = {
  id: string;
  /** What was known of it last. */
  line: () => QuestionLine;
  state: FormState;
  sent: () => Sent;
  /** Why it isn't open any more, once that is so. `null` while it is. */
  gone: () => Gone | null;
};
/**
 * What came of the answer that was sent last from here: it is on its way, the run hasn't looked at it yet, or it
 * isn't sent, for the run hasn't looked at an earlier one yet.
 */
type Sent = "no" | "sending" | "waits" | "another";
/** `asking` until it is known, and `earlier` if an answer from here counts that was changed since. */
type Gone = Became | "asking" | "earlier";
type Kept = Answering & {
  setLine: (line: QuestionLine) => void;
  setSent: (sent: Sent) => void;
  setGone: (gone: Gone) => void;
  isGone: boolean;
  sentNow: Sent;
  /** The draft of the answer that the run hasn't looked at yet. */
  waiting: string | null;
};

const ENDINGS: Partial<Record<RunStatus, string>> = {
  ended: "The run has ended",
  stopped: "The run was stopped",
  failed: "The run has failed",
  lost: "The run isn’t there any more",
  went_on: "Somebody else has gone on with the run",
};

/** From here, as the core says it. */
const HERE = "in the Studio";

/** Why a question can't be answered any more, as a sentence without its period. */
export function goneText(gone: Gone): string {
  if (gone === "earlier") return "The run has taken your earlier answer";
  if (gone === "asking" || gone === "closed") return "This question isn’t open any more";
  if (gone === "time_over") return "The time was over, and the defaults count";
  if (gone.answered !== undefined) return `Somebody has answered ${gone.answered}`;
  return ENDINGS[gone.over] ?? "The run doesn’t ask this any more";
}

/** What is so of the answer that stays in the form. */
export function unsentText(gone: Gone, sent: Sent): string {
  if (gone === "earlier") return "What you have changed since isn’t sent.";
  if (sent === "no" || sent === "another") return "What you wrote isn’t sent.";
  return gone === "closed" ? "It isn’t known whether the run has taken your answer." : "The run didn’t take your answer.";
}

const isFromHere = (gone: Became) => typeof gone === "object" && gone.answered === HERE;
const draftOf = (one: Kept) => JSON.stringify(one.state.newest());
/** Whether the run has taken an answer from here, and what is in the form now is another one. */
const isChanged = (one: Kept, gone: Became) => isFromHere(gone) && one.waiting !== null && one.waiting !== draftOf(one);

export type AnsweringStart = {
  core: Core;
  failed: (error: unknown) => void;
  /** Says something for a moment. */
  say: (text: string) => void;
  /** Hears that the run has taken an answer from here, while its form is still on the page. */
  taken?: () => void;
  /** Hears that a paused run goes on as this one, which the Studio has started. */
  goesOn?: (run: string) => void;
};

/**
 * The questions that runs ask on this computer, and the form of the one that is on the page. What somebody has
 * written into a form stays here, also while another one is shown.
 */
export function createAnswering({ core, failed, say, taken, goesOn }: AnsweringStart) {
  let lines: QuestionLine[] = [];
  let wanted: string | null = null;
  const kept = new Map<string, Kept>();
  /** Those that were answered here: the news of it come later. */
  const done = new Set<string>();

  const [questions, setQuestions] = createSignal<QuestionLine[]>([]);
  /** The paused runs that have all their answers, and only have to be started. */
  const [answered, setAnswered] = createSignal<AnsweredRun[]>([]);
  /** The paused run that somebody wants to be gone, by the engine's id, with its name. */
  const [forgetting, setForgetting] = createSignal<{ runId: string; name: string } | null>(null);
  /** The one that is being started again, by the engine's id. */
  const [starting, setStarting] = createSignal<string | null>(null);
  const [trouble, setTrouble] = createSignal<string | null>(null);
  const [opened, setOpened] = createSignal<Answering | null>(null);
  /** Why the wanted question can't be shown. */
  const [refused, setRefused] = createSignal<{ id: string; words: string } | null>(null);
  /** Counts up when somebody wants to go to the form itself. */
  const [entered, setEntered] = createSignal(0);

  const isThere = (id: string) => lines.some((line) => line.id === id);
  const forget = (id: string) => {
    kept.delete(id);
    if (wanted !== id) return;
    wanted = null;
    setOpened(null);
  };

  const keep = (question: OpenedQuestion, first: QuestionLine): Kept => {
    const { id } = question;
    const [line, setLine] = createSignal(first);
    const [sent, setSent] = createSignal<Sent>("no");
    const [gone, setGone] = createSignal<Gone | null>(null);
    const state = createFormState({ ...question, write: (draft) => core.writeAnswer(id, draft), failed });
    const one: Kept = {
      id,
      line,
      state,
      sent,
      gone,
      setLine,
      setSent: (now) => {
        one.sentNow = now;
        setSent(now);
      },
      setGone: (now) => {
        one.isGone = true;
        setGone(now);
      },
      isGone: false,
      sentNow: "no",
      waiting: null,
    };
    kept.set(id, one);
    return one;
  };

  /** Its question isn't open any more. What somebody has written stays until they close it. */
  const goes = (one: Kept) => {
    // What became of an answer that is on its way is said when it is there.
    if (one.sentNow === "sending") return;
    one.state.stop();
    if (one.sentNow !== "no" || one.waiting !== null) {
      // Its run has taken it, or was over before that.
      one.isGone = true;
      const end = (gone: Became) => {
        if (isChanged(one, gone)) return one.setGone("earlier");
        if (one.waiting !== null && isFromHere(gone)) return forget(one.id);
        one.setGone(gone);
      };
      return void core.whatBecameOf(one.id).then(end, () => end("closed"));
    }
    const wasShown = wanted === one.id;
    if (!one.state.isWritten()) {
      forget(one.id);
      if (!wasShown) return;
      return void core.whatBecameOf(one.id).then((gone) => say(goneText(gone)), failed);
    }
    one.setGone("asking");
    core.whatBecameOf(one.id).then(
      (gone) => one.setGone(gone),
      () => one.setGone("closed"),
    );
  };

  const hear = (all: Questions) => {
    lines = all.questions.filter(({ id }) => !done.has(id));
    for (const id of done) if (!all.questions.some((line) => line.id === id)) done.delete(id);
    setQuestions(lines);
    setAnswered(all.answered);
    setTrouble(all.trouble);
    for (const one of kept.values()) {
      const line = lines.find(({ id }) => id === one.id);
      if (line) one.setLine(line);
      else if (!one.isGone) goes(one);
    }
  };

  const show = (id: string | null) => {
    if (id === wanted && (id === null || kept.has(id))) return;
    // What was typed last is still to be kept.
    if (wanted !== null) void kept.get(wanted)?.state.tell();
    wanted = id;
    setRefused(null);
    const known = id === null ? null : (kept.get(id) ?? null);
    setOpened(known);
    if (id === null || known) return;
    core.question(id).then(
      (question) => {
        const line = lines.find((line) => line.id === id);
        if (wanted !== id || kept.has(id) || !line) return;
        setOpened(keep(question, line));
      },
      (error: unknown) => {
        // It can have gone meanwhile, which the news tell.
        if (wanted === id && isThere(id)) setRefused({ id, words: wordsOf(error) });
      },
    );
  };

  const later = () => {
    const one = wanted === null ? null : kept.get(wanted);
    if (!one || one.isGone) return;
    // The draft first: it lets the countdown stand.
    void one.state
      .tell()
      .then(() => core.putOff(one.id))
      .catch((error: unknown) => {
        if (isThere(one.id)) failed(error);
      });
  };

  const send = async () => {
    const one = wanted === null ? null : kept.get(wanted);
    const canSend = () => one !== null && one !== undefined && !one.isGone && one.sentNow !== "sending";
    // Somebody can press twice before the core has looked at it.
    if (!one || !canSend() || !(await one.state.next()) || !canSend()) return;
    one.state.stop();
    one.setSent("sending");
    try {
      const sent = draftOf(one);
      const answer = await core.answer(one.id, one.state.newest());
      const late = typeof answer === "object" ? answer.too_late : undefined;
      // The run can have taken the one that waited.
      const isFirst = late !== undefined && one.waiting === draftOf(one) && isFromHere(late);
      const next = typeof answer === "object" ? answer.goes_on : undefined;
      const why = typeof answer === "object" ? answer.not_started : undefined;
      if (answer === "taken" || isFirst || next !== undefined || why !== undefined) {
        done.add(one.id);
        lines = lines.filter(({ id }) => id !== one.id);
        setQuestions(lines);
        taken?.();
        forget(one.id);
        if (next !== undefined) goesOn?.(next);
        if (why !== undefined) failed(new Error(`Your answer is kept, but the run hasn’t started: ${why}`));
      } else if (answer === "waits" || answer === "another_waits") {
        if (answer === "waits") one.waiting = sent;
        one.setSent(answer === "waits" || one.waiting === sent ? "waits" : "another");
        // It can still be changed, and what is changed is looked at and kept.
        one.state.stop(false);
        if (!isThere(one.id)) goes(one);
      } else if (typeof answer === "object") {
        one.setSent("no");
        if (answer.too_late !== undefined) one.setGone(isChanged(one, answer.too_late) ? "earlier" : answer.too_late);
        else {
          one.state.stop(false);
          one.state.refused(answer.wrong!);
        }
      }
    } catch (error) {
      one.setSent("no");
      one.state.stop(false);
      if (isThere(one.id)) failed(error);
      else goes(one);
    }
  };

  return {
    hear,
    /** Every question that is open, the oldest first. */
    questions,
    answered,
    /** Starts a paused run again that has all its answers. */
    async goOn({ paused }: AnsweredRun) {
      if (starting() !== null) return;
      setStarting(paused.run_id);
      try {
        goesOn?.(await core.goOnWith(paused.run_id));
      } catch (error) {
        failed(error);
      } finally {
        setStarting(null);
      }
    },
    starting,
    forgetting,
    askToForget: (runId: string, name: string) => setForgetting({ runId, name }),
    dontForget: () => setForgetting(null),
    async forgetRun() {
      const run = forgetting();
      setForgetting(null);
      if (run) await core.forgetRun(run.runId).catch(failed);
    },
    /** Why the questions of this computer can't be read. */
    trouble,
    /** The question whose form is shown. */
    opened,
    refused,
    /** Whether there is a form to show for it: it is open, or somebody has written into it before it went. */
    canShow: (id: string) => questions().some((line) => line.id === id) || opened()?.id === id || kept.has(id),
    show,
    /** Somebody wants to answer, so the form gets the keys. */
    enter: () => setEntered((count) => count + 1),
    entered,
    later,
    /** Goes to the next page, or sends the answer. */
    send,
    /** Closes a form whose question isn't open any more, with what was written into it. */
    close: (id: string) => {
      const one = kept.get(id);
      one?.state.stop();
      forget(id);
    },
    choosePath: (id: string, isFolder: boolean) =>
      core.choosePath(id, isFolder).catch((error: unknown) => {
        failed(error);
        return null;
      }),
  };
}

export type AnsweringAll = ReturnType<typeof createAnswering>;
