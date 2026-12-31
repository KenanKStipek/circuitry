import { createSignal } from "solid-js";
import type {
  AnsweredRun,
  BeforeRun,
  Core,
  EarlierLine,
  LastRun,
  Questions,
  RunDocument,
  RunInput,
  RunList,
  RunNews,
  RunOptions,
  RunView,
  StepDetail,
  StepRow,
  TryReply,
  ValueDetail,
  Values,
} from "../core/core";
import { applyRunChange, applyRunListChange } from "../core/run-changes";
import type { StepId } from "../drawing/overlay";
import { wordsOf } from "../kit/words-of";
import { createAsking } from "./asking";
import { isTyping } from "../commands/keys";
import { silenceOf } from "./silence";
import { isGoing, loopOf, placeOfRow, placeOfWork, questionAt, type Place } from "./on-document";

/** How often a clock on the page moves while a run goes. */
export const TICK_MS = 100;

/** What the line of a paused run is called that has all its answers, on the Runs screen. */
export const lineOfAnswered = ({ paused }: AnsweredRun) => `go-on/${paused.run_id}`;

/** What is told to a screen reader: not every pass of a step, and never a token. */
const TOLD = ["decision", "loop", "plan", "failed", "handled", "warning", "report", "end"];

/** A document that is about to run, and what there is to ask before. */
export type Asked = {
  document: string;
  before: BeforeRun;
  /** Why it is asked once more. */
  problem: string | null;
  /** Somebody wanted to see this before the run, to choose its model. */
  isWanted: boolean;
  /** The files that the run may read and that aren't saved. */
  unsaved: string[];
};

export type WatchingStart = {
  core: Core;
  failed: (error: unknown) => void;
  /** Hears the news of a try. */
  heardTry?: (news: RunNews) => void;
  /** Hears which questions are open, of all runs. */
  heardQuestions?: (questions: Questions) => void;
};

/** The value of the step that ended last, while the run goes. */
function writtenLast(view: RunView, { rows }: Values): string | null {
  if (!isGoing(view.run.status)) return null;
  const values = new Set(rows.flatMap(({ id, is_group }) => (id === null || is_group ? [] : id)));
  const written = view.steps.filter(({ id, ended }) => ended !== null && values.has(id));
  return written.reduce<StepRow | null>((last, row) => (last && last.ended! > row.ended! ? last : row), null)?.id ?? null;
}

/** The new values, with the rows that are as before as the same objects. */
function sameRows(before: Values | null, now: Values): Values {
  const known = new Map(before?.rows.map((row) => [row.id ?? row.name, row]));
  const rows = now.rows.map((row) => {
    const old = known.get(row.id ?? row.name);
    return old && JSON.stringify(old) === JSON.stringify(row) ? old : row;
  });
  return { ...now, rows };
}

/**
 * The runs, and the one that is open: what all screens share of them. The core tells what changes, at
 * most ten times a second. What didn't change stays the same object, and so its part of the page as it is.
 */
export function createWatching({ core, failed, heardTry, heardQuestions }: WatchingStart) {
  // Plain values, for a signal has its new value only later. The signals are what the page shows of them.
  let view: RunView | null = null;
  let runs: RunList | null = null;
  let place: Place | null = null;
  let isFollowing = true;
  let store: Values | null = null;
  let listShown = false;
  let storeShown = false;
  let hasHeardQuestions = false;
  /** The questions that are open, of all runs. The Runs screen has them above the runs. */
  let waiting: string[] = [];
  let valueId: string | null = null;
  let searched = "";
  let lastPath: string | null = null;
  /** The row that is selected as soon as the run has it. */
  let wanted: { run: string; row: string } | null = null;
  /** The runs that the Studio started, as far as it was told. */
  const own = new Set<string>();

  const [run, setRun] = createSignal<RunView | null>(null);
  const [list, setList] = createSignal<RunList | null>(null);
  const [line, setLine] = createSignal<string | null>(null);
  const [document, setDocument] = createSignal<RunDocument | null>(null);
  const [selected, setSelected] = createSignal<Place | null>(null);
  const [following, setFollowing] = createSignal(true);
  const [detail, setDetail] = createSignal<StepDetail | null>(null);
  const [values, setValues] = createSignal<Values | null>(null);
  const [selectedValue, setSelectedValue] = createSignal<string | null>(null);
  const [value, setValue] = createSignal<ValueDetail | null>(null);
  const [search, setSearch] = createSignal("");
  const [lastRun, setLastRun] = createSignal<LastRun | null>(null);
  const [asked, setAsked] = createSignal<Asked | null>(null);
  const [earlier, setEarlier] = createSignal<EarlierLine | null>(null);
  const [asItRan, setAsItRan] = createSignal<TryReply | null>(null);
  const [told, setTold] = createSignal("");
  const [clock, setClock] = createSignal(Date.now());

  /** The silences of models that were told, each once: the row, and when it began. */
  let toldSilences = new Set<string>();
  const tellSilences = () => {
    if (!view?.run.started) return;
    const now = Date.now() - Date.parse(view.run.started);
    const isNew = (row: StepRow) => silenceOf(row, now) !== null && !toldSilences.has(`${row.id} ${row.silent_since}`);
    const silent = view.steps.filter(isNew);
    for (const { id, silent_since } of silent) toldSilences.add(`${id} ${silent_since}`);
    if (silent.length > 0) setTold(silent.map(({ name }) => `${name}: nothing from its model for a while`).join(". "));
  };

  let ticking: ReturnType<typeof setInterval> | undefined;
  /** The clock only goes while something that it is for is on the page. */
  const keepTime = () => {
    const isListGoing = listShown && runs?.lines.some(({ group }) => group === "running");
    const goes = isGoing(view?.run.status) || isListGoing || waiting.length > 0;
    if (!goes) {
      clearInterval(ticking);
      ticking = undefined;
    } else if (ticking === undefined) {
      setClock(Date.now());
      ticking = setInterval(() => {
        if (globalThis.document.hidden) return;
        setClock(Date.now());
        tellSilences();
      }, TICK_MS);
    }
  };

  /** The run that the open one goes on in, and what the step where it began was there. */
  const earlierOnes = createAsking(
    (id: string) => core.earlierLine(id),
    (line, id) => {
      setEarlier(line);
      const from = view?.run.id === id ? view.run.from : null;
      if (!line || !from?.is_edited) return;
      // A step that can't be tried has nothing to show here, and that is no news.
      const show = ({ as_it_ran }: { as_it_ran: TryReply }) => {
        if (view?.run.id === id) setAsItRan(as_it_ran);
      };
      core.tryStepOf(line.id, from.step).then(show, () => {});
    },
    failed,
  );
  const documents = createAsking((id: string) => core.runDocument(id), setDocument, failed);
  const details = createAsking(({ run, row }: { run: string; row: string }) => core.runStep(run, row), setDetail, failed);
  const stores = createAsking(
    ({ run, search }: { run: string; search: string }) => core.runValues(run, search || null),
    (all: Values) => {
      store = sameRows(store, all);
      setValues(store);
      const newest = isFollowing && !searched && view ? writtenLast(view, all) : null;
      const isThere = (wanted: string | null | undefined) => all.rows.some(({ id }) => id !== null && id === wanted);
      if (newest !== null) showValue(newest);
      else if (!isThere(valueId)) {
        const first = all.rows.find(({ id, is_group }) => id !== null && !is_group)?.id ?? null;
        showValue(isThere(place?.row) ? place!.row : first);
      }
    },
    failed,
  );
  const wholeValues = createAsking(({ run, id }: { run: string; id: string }) => core.runValue(run, id), setValue, failed);
  const lastRuns = createAsking((path: string) => core.lastRun(path), setLastRun, failed);

  const showValue = (id: string | null) => {
    if (id === valueId) return;
    setValue(null);
    valueId = id;
    setSelectedValue(id);
    if (id !== null && view) wholeValues.want({ run: view.run.id, id });
    else wholeValues.drop();
  };
  const askForStore = () => {
    if (!view) return;
    stores.want({ run: view.run.id, search: searched });
    if (valueId !== null) wholeValues.want({ run: view.run.id, id: valueId });
  };
  const searchFor = (text: string) => {
    if (text === searched) return;
    searched = text;
    setSearch(text);
    askForStore();
  };

  const goTo = (next: Place | null) => {
    if (next?.step === place?.step && next?.row === place?.row) return;
    if (next?.row !== place?.row) {
      setDetail(null);
      if (next && view) details.want({ run: view.run.id, row: next.row });
      else details.drop();
    }
    place = next;
    setSelected(next);
  };
  const stopFollowing = () => {
    wanted = null;
    isFollowing = false;
    setFollowing(false);
  };
  const follow = () => {
    // Somebody is at a question, and what else goes on doesn't take it away.
    if (view && questionAt(view, place) !== null) return;
    const work = view && placeOfWork(view);
    // Between two steps nothing runs for a moment.
    if (work) goTo(work);
  };
  /** The questions of the open run that somebody was already shown. */
  let shownQuestions = new Set<string>();
  /** The one that came up last, while the run was watched. */
  let newQuestion: string | null = null;
  /**
   * Goes to a question that is new, but not while somebody types or is at an option of a form: then it is looked at again
   * with the next news.
   */
  const goToQuestion = (isWatched: boolean) => {
    const focused = globalThis.document.activeElement;
    if (!view || isTyping(focused) || focused?.matches("input")) return;
    const asks = view.steps.filter(
      ({ status, question }) => status === "asks" && question?.id && !shownQuestions.has(question.id),
    );
    const first = asks[0];
    const at = first && placeOfRow(view, first.id);
    if (!at) return;
    for (const { question } of asks) shownQuestions.add(question!.id!);
    if (questionAt(view, place) !== null) return;
    if (isWatched) newQuestion = first.question!.id;
    goTo(at);
  };

  /** The keys of the Runs screen always have something to act on. */
  const keepLine = () => {
    const all = [...waiting, ...(runs?.lines.map(({ id }) => id) ?? [])];
    setLine((id) => (id !== null && all.includes(id) ? id : (all[0] ?? null)));
  };

  const goToWanted = () => {
    if (!wanted || wanted.run !== view?.run.id) return;
    const at = placeOfRow(view, wanted.row);
    if (!at) return;
    stopFollowing();
    goTo(at);
  };

  const hear = (news: RunNews) => {
    if (news.try) heardTry?.(news);
    else if (news.questions) {
      hasHeardQuestions = true;
      waiting = [...news.questions.questions.map(({ id }) => id), ...news.questions.answered.map(lineOfAnswered)];
      heardQuestions?.(news.questions);
      keepLine();
    } else if (news.runs || news.runs_change) {
      runs =
        news.runs ?? applyRunListChange(runs ?? { totals: { runs: 0, tokens: "", cost: null }, lines: [] }, news.runs_change!);
      for (const { id, can_stop } of runs.lines) if (can_stop) own.add(id);
      setList(runs);
      keepLine();
    } else if (news.run) {
      const isAnother = news.run.run.id !== view?.run.id;
      view = news.run;
      setRun(view);
      if (isAnother) {
        setDocument(null);
        documents.want(view.run.id);
        setEarlier(null);
        setAsItRan(null);
        if (view.run.from) earlierOnes.want(view.run.id);
        else earlierOnes.drop();
        store = null;
        setValues(null);
        showValue(null);
        searched = "";
        setSearch("");
        goTo(null);
        isFollowing = true;
        setFollowing(true);
        shownQuestions = new Set();
        toldSilences = new Set();
      }
      goToQuestion(false);
      goToWanted();
      if (isFollowing) follow();
      if (storeShown) askForStore();
    } else if (news.run_change && view?.run.id === news.run_change.id) {
      const before = view;
      view = applyRunChange(view, news.run_change);
      setRun(view);
      if (view.run.document_reads !== before.run.document_reads) documents.want(view.run.id);
      goToQuestion(true);
      goToWanted();
      if (isFollowing) follow();
      const rowIn = ({ steps }: RunView) => steps.find(({ id }) => id === place?.row);
      const [then, now] = [rowIn(before), rowIn(view)];
      // While a reply is written only its tokens grow, which the totals have.
      if (place && now && (then !== now || now.status === "running")) details.want({ run: view.run.id, row: place.row });
      if (storeShown) askForStore();
      const happened = view.story.filter((line) => TOLD.includes(line.sign) && !before.story.some(({ id }) => id === line.id));
      if (happened.length > 0) setTold(happened.map(({ text }) => text).join(". "));
    }
    keepTime();
  };

  const open = async (id: string) => {
    try {
      await core.openRun(id);
      // It is the selected one when one comes back to the list.
      setLine(id);
      return true;
    } catch (error) {
      failed(error);
      return false;
    }
  };

  const openOwn = (id: string) => {
    own.add(id);
    return open(id);
  };

  /** Starts it and opens the run. Fails with the core's words. */
  const start = async (path: string, inputs: RunInput[], options: RunOptions) => {
    const id = await core.startRun(path, inputs, options);
    setAsked(null);
    return openOwn(id);
  };

  return {
    /** Once, before anything else is asked. */
    async begin() {
      await core.onRunNews(hear);
      const questions = await core.questions();
      // The news can overtake the reply, and then they are newer.
      if (!hasHeardQuestions) hear({ questions });
    },
    /** The run that is open, as it is now. */
    run,
    /** The document that it is of, as it was then. */
    document,
    /** The runs, while they are shown. */
    list,
    /** The selected one of them, or of the questions above them. */
    line,
    selectLine: setLine,
    /** The step that is selected in the run, and which of its passes. */
    selected,
    detail,
    /** The question that the selected step asks, or has asked. */
    question: () => run()?.steps.find(({ id }) => id === selected()?.row)?.question?.id ?? null,
    isNewQuestion: (id: string | null) => id !== null && id === newQuestion,
    following,
    values,
    selectedValue,
    /** Selects a value by hand, which ends following. */
    selectValue(id: string) {
      stopFollowing();
      showValue(id);
    },
    value,
    /** Only values that have this text in them are in the Store, if there is one. */
    search,
    searchFor,
    /** The run that the open one goes on in, up to where they part and after it. */
    earlier,
    /** What the run that the open one goes on in is called, as in the list if it is still there. */
    earlierName: () => earlier()?.name ?? run()?.run.from?.name ?? "",
    /** What the step where the open run began was in the earlier one, if the person wrote it anew. */
    asItRan,
    /** Opens a run that the Studio has just started. */
    openOwn,
    /** What the document in the Write screen did in its latest run. */
    lastRun,
    lookAtLastRun(path: string | null) {
      if (path !== lastPath) setLastRun(null);
      lastPath = path;
      if (path === null) lastRuns.drop();
      else lastRuns.want(path);
    },
    asked,
    /** What just happened, in words, for a screen reader. */
    told,
    /** The time now, moving only while a run goes. */
    clock,
    /** Milliseconds since a run started. */
    since: (started: string | null) => (started === null ? 0 : Math.max(clock() - Date.parse(started), 0)),
    /** Whether there is work to go with. */
    canFollow: () => isGoing(run()?.run.status),
    canStop: () => {
      const head = run()?.run;
      return head !== undefined && isGoing(head.status) && own.has(head.id);
    },
    showList(shown: boolean) {
      if (shown === listShown) return;
      listShown = shown;
      core.showRuns(shown).catch(failed);
      keepTime();
    },
    showStore(shown: boolean) {
      storeShown = shown;
      if (shown) askForStore();
    },
    open,
    /** Selects a step by hand, which ends following. Without a row it is its last one. */
    select(step: StepId, row?: string) {
      if (!view) return;
      const of = loopOf(step) ?? step;
      const its = row ?? view.steps.findLast((other) => other.step === of)?.id;
      // An `if` without a name stands at what is around it.
      const id = its ?? view.decisions.findLast((other) => other.step === of)?.row;
      stopFollowing();
      if (id !== undefined) goTo({ step, row: id });
    },
    /** Selects a row of a run that was just opened as if by hand. The news of it can come later. */
    selectOnceThere(run: string, row: string) {
      wanted = { run, row };
      goToWanted();
    },
    toggleFollowing() {
      wanted = null;
      isFollowing = !isFollowing;
      setFollowing(isFollowing);
      if (!isFollowing) return;
      follow();
      // What is searched for hides the rest.
      searchFor("");
      if (storeShown) askForStore();
    },
    /**
     * Runs a document, or asks first what there is to ask or to say, which there is `always` if somebody wants to see
     * it. The run may read the files *unsaved*, which is said. Answers whether a run was started.
     */
    async beginRun(path: string, always = false, unsaved: string[] = []): Promise<boolean> {
      try {
        const before = await core.beforeRun(path);
        const asks = before.asks.length > 0 || before.inputs.length > 0;
        const says =
          before.unsupported.length > 0 || before.not_fetched.length > 0 || before.model.leaves !== null || unsaved.length > 0;
        if (always || asks || says) {
          setAsked({ document: path, before, problem: null, isWanted: always, unsaved });
          return false;
        }
        return await start(path, [], { label: null, engine: null, allow: [] });
      } catch (error) {
        failed(error);
        return false;
      }
    },
    start,
    /**
     * Runs what was asked about, with a yes to what was shown of it and nothing else. If it needs something
     * else by now, that is asked, with the inputs as they were given. Answers whether a run was started.
     */
    async startAsked(inputs: RunInput[], engine: "cof" | null): Promise<boolean> {
      const about = asked();
      if (!about) return false;
      const { document, before } = about;
      try {
        return await start(document, inputs, { label: null, engine, allow: before.asks });
      } catch (error) {
        const now = await core.beforeRun(document).catch(() => null);
        if (!now?.asks.some((need) => !before.asks.includes(need))) throw error;
        const given = [...before.inputs.map(({ name }) => ({ name, value: "" })), ...inputs];
        const last = { ...now.last, ...Object.fromEntries(given.map(({ name, value }) => [name, value])) };
        setAsked({ ...about, before: { ...now, last }, problem: wordsOf(error) });
        return false;
      }
    },
    dontRun: () => setAsked(null),
    async stop() {
      if (!view) return;
      await core.stopRun(view.run.id).catch(failed);
    },
    async dismiss(id: string) {
      const at = runs?.lines.findIndex((line) => line.id === id) ?? -1;
      const next = runs?.lines[at + 1] ?? runs?.lines[at - 1];
      try {
        await core.dismissRun(id);
        if (next) setLine(next.id);
      } catch (error) {
        failed(error);
      }
    },
  };
}

export type Watching = ReturnType<typeof createWatching>;
