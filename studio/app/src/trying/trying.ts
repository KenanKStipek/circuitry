import { createSignal } from "solid-js";
import type {
  BeforeStart,
  Core,
  GoOnWith,
  NamedModel,
  OpenText,
  RunNews,
  RunOptions,
  StartOf,
  TryStep,
  TryView,
  TryWith,
} from "../core/core";
import { questionIn } from "../drawing/words";
import { toast } from "../kit/toast";
import { visible } from "../kit/quoted";
import { wordsOf } from "../kit/words-of";
import { TICK_MS } from "../runs/watching";

/** The column of the run's own reply. The others have the ids of their tries. */
export const AS_IT_RAN = "as-it-ran";

export const isTryGoing = ({ status }: TryView) => status === "waits" || status === "runs" || status === "stopping";

/** What is asked before something starts from a step of a run, or before a text is changed: one dialog for all. */
export type StartAsked = { run: string; step: string; before: BeforeStart; problem: string | null; unsaved: string[] } & (
  | { what: "try"; changed: TryWith }
  | { what: "go-on"; value: GoOnWith }
  /** The person hasn't said yet whether the step runs again or has a value of theirs, `now` its own. */
  | { what: "choose"; name: string; now: string | null }
);
/** The files as they would be, and what has changed in them since the run. */
export type KeepAsked = { files: OpenText[]; notes: string[] };

/**
 * Whether there is anything to say before it starts. *unsaved* are files that it may read, and *leaves* is where its
 * prompts go, if that is to be said.
 */
const hasToAsk = ({ asks, notes, cannot, run }: BeforeStart, unsaved: string[], leaves = run.model.leaves) =>
  unsaved.length > 0 ||
  asks.length > 0 ||
  notes.length > 0 ||
  cannot !== null ||
  run.unsupported.length > 0 ||
  run.not_fetched.length > 0 ||
  leaves !== null;
/** A yes to what was shown. What electricity can't run yet, cof runs. */
const yesTo = ({ asks, run }: BeforeStart): RunOptions => ({
  label: null,
  engine: run.unsupported.length > 0 ? "cof" : null,
  allow: asks,
});

/** What the prompt is while it is edited, without the empty lines at its end: they come back when it is used. */
const endOf = (text: string) => /\n*$/.exec(text)![0];
export const withoutEnd = (text: string) => text.slice(0, text.length - endOf(text).length);

export type TryingStart = {
  core: Core;
  failed: (error: unknown) => void;
  /** The texts that are open in the editors. */
  openTexts: () => OpenText[];
  /**
   * Saves the files that aren't and that what starts reads. Answers with the others that it may read, or with null if one
   * can't be saved: then nothing starts.
   */
  saveUsed: (of: StartOf) => Promise<string[] | null>;
  /** Puts new texts into the editors, where they can be undone. */
  change: (files: OpenText[]) => Promise<void>;
};

/** What was tried of a step of a run, and what there is to try. */
export function createTrying({ core, failed, openTexts, saveUsed, change }: TryingStart) {
  // Plain values, for a signal has its new value only later.
  let its: TryStep | null = null;
  let all: TryView[] = [];
  let text = "";
  let shown = false;
  let about: StartAsked | null = null;
  /** Counts the questions, so that an answer that comes late changes no newer one. */
  let asking = 0;

  const [step, setStep] = createSignal<TryStep | null>(null);
  const [tries, setTries] = createSignal<TryView[]>([]);
  const [chosen, setChosen] = createSignal(AS_IT_RAN);
  const [isEdited, setIsEdited] = createSignal(false);
  const [modelsOpen, setModelsOpen] = createSignal(false);
  const [asked, setAsked] = createSignal<StartAsked | null>(null);
  const [keepAsked, setKeepAsked] = createSignal<KeepAsked | null>(null);
  const [told, setTold] = createSignal("");
  const [clock, setClock] = createSignal(Date.now());
  /** The text for each step, for when one comes back to it. */
  const texts = new Map<string, string>();
  /** The run, and where the prompts of its tries go, once it was said. The core remembers it only for whole runs. */
  const said = new Set<string>();
  const ask = (now: StartAsked | null) => {
    asking++;
    about = now;
    setAsked(now);
  };
  const keyOf = ({ run, step }: { run: string; step: string }) => `${run} ${step}`;

  let ticking: ReturnType<typeof setInterval> | undefined;
  const keepTime = () => {
    const goes = shown && all.some(isTryGoing);
    if (!goes) {
      clearInterval(ticking);
      ticking = undefined;
    } else if (ticking === undefined) {
      setClock(Date.now());
      ticking = setInterval(() => {
        if (!document.hidden) setClock(Date.now());
      }, TICK_MS);
    }
  };
  const put = (now: TryView[]) => {
    all = now;
    setTries(all);
    keepTime();
  };

  /** What is told to a screen reader when a try is over. */
  const wordsOfEnd = ({ came, status }: TryView): string => {
    const by = came.line ?? its?.names.at(-1) ?? "";
    if (status === "stopped") return `The try with ${by} was stopped`;
    if (status === "failed") return `The try with ${by} failed. ${came.error ?? ""}`.trim();
    const { question } = came;
    const answer = question?.answer
      ? `. ${questionIn(question.text ?? "") ?? question.name} ${question.answer}, ${question.leads ?? ""}`
      : "";
    return `The try with ${by} is done${came.time ? ` after ${came.time}` : ""}${answer}`;
  };

  const hear = ({ try: view }: RunNews) => {
    if (!view || view.run !== its?.run || view.step !== its.step) return;
    const at = all.findIndex(({ id }) => id === view.id);
    const before = all[at];
    put(at < 0 ? [...all, view] : all.with(at, view));
    if (before && isTryGoing(before) && !isTryGoing(view)) setTold(wordsOfEnd(view));
  };

  /** The prompt on the left, if it isn't the one that ran. */
  const edited = () => (its?.prompt && text !== withoutEnd(its.prompt.text) ? text + endOf(its.prompt.text) : null);
  /** What a try is told of it. That a file has it is no news, but the file can be another one by now: with a kept prompt. */
  const prompt = () => (its?.prompt?.file != null ? text + endOf(its.prompt.text) : edited());
  const chosenTry = () => tries().find(({ id }) => id === chosen()) ?? null;
  /** What would be tried now: the text on the left, with the model of the chosen column. Null is the one that ran. */
  const changed = (model?: NamedModel): TryWith => {
    if (model) return { prompt: prompt(), model };
    const came = all.find(({ id }) => id === chosen())?.came;
    const isOther = came && its && (came.provider !== its.as_it_ran.provider || came.model !== its.as_it_ran.model);
    const other = isOther && came.provider && came.model ? { provider: came.provider, model: came.model } : null;
    return { prompt: prompt(), model: other };
  };

  const startTry = async (run: string, row: string, wanted: TryWith, before: BeforeStart) => {
    const id = await core.tryStep(run, row, wanted, yesTo(before));
    const { leaves } = before.run.model;
    if (leaves !== null) said.add(`${run} ${leaves}`);
    ask(null);
    if (its && keyOf(its) === keyOf({ run, step: row })) {
      // The news of it can come sooner than its id, or later.
      const now = await core.tries(run);
      if (its && keyOf(its) === keyOf({ run, step: row })) put(now.filter(({ step }) => step === row));
      setChosen(id);
    }
  };
  const goOn = async (run: string, row: string, value: GoOnWith, before: BeforeStart) => {
    const id = await core.goOn(run, row, value, yesTo(before));
    ask(null);
    return id;
  };

  return {
    /** The step that is tried, and the run it is of. */
    step,
    /** Its tries, the first one first. */
    tries,
    chosen,
    choose: setChosen,
    chosenTry,
    /** Whether the text isn't the one that ran. */
    isEdited,
    modelsOpen,
    asked,
    keepAsked,
    told,
    hear,
    /** Milliseconds since a try's step began, moving only while a try goes. */
    since: (started: string | null) => (started === null ? 0 : Math.max(clock() - Date.parse(started), 0)),
    /** Whether the view is on the page: its clocks go only then. */
    show(on: boolean) {
      shown = on;
      keepTime();
    },
    /** Opens a step of a run. Answers whether it can be tried, and says why not. */
    async open(run: string, row: string): Promise<boolean> {
      try {
        // A prompt that is in a file is shown as it is on the disk.
        if ((await saveUsed({ try: { run, step: row, changed: { prompt: null, model: null } } })) === null) return false;
        const found = await core.tryStepOf(run, row);
        if (found.cannot) {
          toast(found.cannot);
          return false;
        }
        const known = await core.tries(run);
        its = found;
        text = texts.get(keyOf(found)) ?? withoutEnd(found.prompt?.text ?? "");
        setIsEdited(edited() !== null);
        setStep(found);
        put(known.filter(({ step }) => step === row));
        setChosen(all.at(-1)?.id ?? AS_IT_RAN);
        return true;
      } catch (error) {
        failed(error);
        return false;
      }
    },
    text: () => text,
    /** The editor has another text. */
    setText(now: string) {
      text = now;
      if (its) texts.set(keyOf(its), now);
      setIsEdited(edited() !== null);
    },
    changed,
    /** Goes to the column beside the chosen one. */
    chooseBeside(by: number) {
      const ids = [AS_IT_RAN, ...all.map(({ id }) => id)];
      setChosen((id) => ids[Math.min(Math.max(ids.indexOf(id) + by, 0), ids.length - 1)]!);
    },
    openModels: () => setModelsOpen(true),
    closeModels: () => setModelsOpen(false),
    /** Tries the step with the text as it is now. Asks first, if there is something to ask. */
    async try(model?: NamedModel) {
      if (!its) return;
      const { run, step } = its;
      setModelsOpen(false);
      const wanted = changed(model);
      try {
        const unsaved = await saveUsed({ try: { run, step, changed: wanted } });
        if (unsaved === null) return;
        const before = await core.beforeTry(run, step, wanted);
        const { leaves } = before.run.model;
        if (hasToAsk(before, unsaved, said.has(`${run} ${leaves}`) ? null : leaves))
          ask({ what: "try", run, step, before, changed: wanted, problem: null, unsaved });
        else await startTry(run, step, wanted, before);
      } catch (error) {
        failed(error);
      }
    },
    /** Asks how a new run goes on from a step, which is `now` what it was. */
    async askGoOn(run: string, step: string, name: string, now: string | null) {
      try {
        const unsaved = await saveUsed({ go_on: run });
        if (unsaved === null) return;
        const before = await core.beforeGoOn(run, step, "nothing");
        ask({ what: "choose", run, step, before, name, now, problem: null, unsaved });
      } catch (error) {
        failed(error);
      }
    },
    /** The person chose whether the step runs again or has a value. What there is to say depends on it. */
    async chooseValue(value: GoOnWith) {
      const asked = about;
      if (asked?.what !== "choose") return;
      const mine = ++asking;
      try {
        const before = await core.beforeGoOn(asked.run, asked.step, value);
        if (mine === asking) ask({ ...asked, before, problem: null });
      } catch (error) {
        if (mine === asking) failed(error);
      }
    },
    /** Goes on with the reply of a try. Answers with the new run, or null if there is something to ask. */
    async goOnWithReply(id: string): Promise<string | null> {
      const it = all.find((view) => view.id === id);
      if (!it) return null;
      const value: GoOnWith = { try: it.id };
      try {
        const unsaved = await saveUsed({ go_on: it.run });
        if (unsaved === null) return null;
        const before = await core.beforeGoOn(it.run, it.step, value);
        if (!hasToAsk(before, unsaved)) return await goOn(it.run, it.step, value, before);
        ask({ what: "go-on", run: it.run, step: it.step, before, value, problem: null, unsaved });
      } catch (error) {
        failed(error);
      }
      return null;
    },
    /**
     * Starts what was asked about, with a yes to what was shown and nothing else. If there is more to say by
     * now, that is asked. Answers with the new run, if it is one.
     */
    async startAsked(chosenValue?: GoOnWith): Promise<string | null> {
      const asked = about;
      if (!asked) return null;
      const { run, step, before } = asked;
      const value = asked.what === "go-on" ? asked.value : (chosenValue ?? "nothing");
      const again = () => (asked.what === "try" ? core.beforeTry(run, step, asked.changed) : core.beforeGoOn(run, step, value));
      try {
        if (asked.what !== "try") return await goOn(run, step, value, before);
        await startTry(run, step, asked.changed, before);
        return null;
      } catch (error) {
        const now = await again().catch(() => null);
        if (!now?.asks.some((key) => !before.asks.includes(key))) throw error;
        ask({ ...asked, before: now, problem: wordsOf(error) });
        return null;
      }
    },
    dontStart: () => ask(null),
    stop: (id: string) => core.stopTry(id).catch(failed),
    /** Closes a try, which deletes it. */
    async close(id: string) {
      try {
        await core.closeTry(id);
        const at = all.findIndex((view) => view.id === id);
        put(all.filter((view) => view.id !== id));
        setChosen((now) => (now === id ? ((all[at] ?? all.at(-1))?.id ?? AS_IT_RAN) : now));
      } catch (error) {
        failed(error);
      }
    },
    /** Puts the text into the document, or into the file that has the prompt. Nothing is saved. */
    async keep() {
      const now = edited();
      if (!its || now === null) return;
      try {
        const kept = await core.keep(its.run, its.step, { prompt: now, model: null }, openTexts());
        if (kept.notes.length > 0) return void setKeepAsked(kept);
        if (kept.files.length === 0) return void toast("The document says it already");
        await this.keepNow(kept.files);
      } catch (error) {
        failed(error);
      }
    },
    /** The same, after a yes to what was said of it. */
    async keepNow(files: OpenText[]) {
      setKeepAsked(null);
      try {
        await change(files);
        toast(`Kept in ${visible(files.map(({ path }) => path).join(", "))}. It isn’t saved yet`);
      } catch (error) {
        failed(error);
      }
    },
    dontKeep: () => setKeepAsked(null),
  };
}

export type Trying = ReturnType<typeof createTrying>;
