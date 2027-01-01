import type {
  BeforeRun,
  Core,
  Engines,
  LastRun,
  OnlyInCof,
  Outline,
  Problem,
  RunChange,
  RunLine,
  RunList,
  RunNews,
  RunView,
  StepDetail,
  StepStatus,
  ValueDetail,
  Values,
} from "./core";
import { applyRunChange } from "./run-changes";
import { askedElsewhere, nextOf, recordedForms, standInQuestions, type StandInQuestion } from "./stand-in-questions";
import { standInModels, type ModelsAround } from "./stand-in-models";
import { modelsOfRun, recordedTries, standInTries, WENT_ON } from "./stand-in-tries";

export interface RecordedRun {
  outline: Outline;
  /** What each step did. */
  did: LastRun["steps"];
  first: RunView;
  /** Each with the milliseconds after the run's start when it came. */
  changes: [number, RunChange][];
  last: RunView;
  steps: Record<string, StepDetail>;
  values: Values;
  value: Record<string, ValueDetail>;
}

interface Recorded {
  runs: Record<string, RecordedRun>;
  list: RunList;
  /** The line of `issue` while it runs. */
  running: RunLine;
  /** Milliseconds, and how the core tells such a time. */
  times: [number, string][];
}

/** The runs of `studio-core/tests/runs`, as the app would tell of them. */
export async function recordedRuns(): Promise<Recorded> {
  const { default: recorded } = await import("./recorded-runs.json");
  return recorded as unknown as Recorded;
}

/** What a step that hasn't ended doesn't have yet. */
const UNDONE = { sent: null, received: null, cached: null, finish: null, reply: null, output: null, record: null, attempts: [] };

/** A picture for `?picture=yes`: a red one, one by one. */
const DOT =
  "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8DwHwAFBQIAX8jx0gAAAABJRU5ErkJggg==";

type Runs = Pick<
  Core,
  | "engines"
  | "chooseElectricity"
  | "beforeRun"
  | "startRun"
  | "stopRun"
  | "goingRuns"
  | "dismissRun"
  | "lastRun"
  | "showRuns"
  | "openRun"
  | "closeRun"
  | "chooseRun"
  | "runDocument"
  | "runStep"
  | "runValues"
  | "runValue"
  | "runImage"
  | "onRunNews"
> &
  ReturnType<typeof standInTries> &
  ReturnType<typeof standInQuestions> &
  ReturnType<typeof standInModels>;

const LONG = `${"hub:part/".repeat(222)}end`;

const NOTHING_NEW = { run: null, steps: null, passes: null, decisions: null, written: null, story: null, timeline: null };

/** The steps that need programs, for `?needs=`: one, fifty (`many`), or one with a very long name (`long`). */
const stepsOf = (needs: string | null) =>
  needs === "many"
    ? Array.from({ length: 50 }, (_, at) => `step_${at + 1} · shell`)
    : [needs === "long" ? `${LONG} · tests · shell` : "tests · shell"];

/** What a document with many needs sets for its own run. */
const SETTINGS = [
  {
    path: "runtime.adapters.claude_code.binary",
    value: '"/opt/tools/claude"',
    runs: true,
    about: "adapter program, its environment or arguments: what Circuitry executes",
  },
];

/** With `?silent=yes` nothing comes any more after so many milliseconds of `issue`: `review` runs then. */
const SILENT_AFTER = 36_000;
/** What the core says of the wait for a model of `claude_code`, with a limit that somebody set. */
const ABOUT_WAIT = [
  "Claude Code prints nothing while a model thinks without showing it. At a high thinking level that can take a quarter of an hour.",
  "The call ends by itself 20 minutes after its start (the prompt's `timeout_ms`).",
];

/** With `?refused=yes`: what is wrong with a document, and what the engine says of it. */
const WRONG = `effects[0].type: 'promt' is not one of ['prompt', 'tool', 'use'] — did you mean 'prompt'?`;
const ERROR: Problem = {
  code: "schema",
  severity: "error",
  message: WRONG,
  document_path: "effects[0].type",
  span: { start: { line: 2, column: 10, offset: 0 }, end: { line: 2, column: 15, offset: 0 } },
  needs_disk: false,
  fix: null,
};
const REFUSED = `Orchestration validation failed:\n  - ${WRONG}`;

/** The recorded run that asks a person. The recorded list doesn't have it: it is there once it was started. */
const ASKS = "release";

/** Which cof there is, with `?cof=old` or `?cof=none`. */
const COFS: Record<string, Engines["cof"]> = {
  new: { version: "0.4.0", new_enough: true, starts_from_a_step: true, place: "/usr/local/bin/cof" },
  old: { version: "0.2.0", new_enough: false, starts_from_a_step: false, place: "/usr/local/bin/cof" },
};
const only = (kind: OnlyInCof["kind"], name: string, steps: string[] = []): OnlyInCof => ({
  kind,
  name,
  steps,
  used: [],
  only_in_run: false,
});
const tool = (name: string, ...steps: string[]) => only("tool", name, steps);
const TWO_TOOLS = [
  tool("pdf_extract", "extracted", "appendix", "tables", "figures", "references"),
  tool("python_eval", "pages", "chapters", "numbers", "summary"),
];
/** What only cof has, with `?unsupported=yes`, more of it with `?unsupported=many`, and in a used document with `used`. */
const ONLY_IN_COF: Record<string, OnlyInCof[]> = {
  yes: TWO_TOOLS,
  many: [
    only("field", "runtime.persistence"),
    ...TWO_TOOLS,
    tool("web_search", "sources"),
    tool("notion", "publish"),
    tool("slack", "tell"),
    only("adapter", "litellm", ["review"]),
  ],
  used: [{ ...tool("pdf_extract"), used: [{ document: "parts/read.yml", steps: ["extracted"] }] }],
};

/**
 * Stands in for the app's runs. A run that is started is the recorded one of a document with that
 * name, or else `issue`, and is played at the speed it had; `?speed=10` in the address makes it ten
 * times as fast. The others are over. With `?needs=yes` a document needs commands and the network
 * (`many` and `long` are for the size of the question, and a run of the second is refused),
 * and with `?unsupported=yes` electricity can't run it (`many` has more reasons, and with `used` a document that it uses has one; `?cof=none` and `?cof=old` are for the cof there is). With `?asks=yes` a run of `release.yml` waits at its
 * questions until somebody answers, and with `?asks=all` two others do that nothing else is known of. With `?asks=paused` these two and the
 * run of `release.yml` were put aside at their questions. With `?picture=yes` every value names a picture. With
 * `?refused=yes` a document has an error, and each run ends before its first step. With
 * `?silent=yes` the model of `issue`'s second `review` says nothing any more.
 */
export function standInRuns(
  address: URLSearchParams,
  inputsOf: (document: string) => Promise<BeforeRun["inputs"]>,
  readFile: (path: string) => Promise<string>,
  own: ModelsAround["own"] = async () => null,
): Runs {
  const speed = Number(address.get("speed") ?? 1);
  const listeners: ((news: RunNews) => void)[] = [];
  /** The runs that were started here, with how each one is now. */
  const started = new Map<string, { view: RunView; at: number; timer?: ReturnType<typeof setTimeout> }>();
  const dismissed = new Set<string>();
  const allowed = new Set<string>();
  const lastInputs = new Map<string, Record<string, string>>();
  let open: string | null = null;
  let listShown = false;

  /** The recorded run, as if it had begun now. */
  const begunNow = (head: RunView["run"], begun: string) => ({ ...head, started: begun });

  const tell = (news: RunNews) => listeners.forEach((hear) => hear(news));
  const isGoing = (id: string) => ["starting", "running", "waits", "stopping"].includes(started.get(id)?.view.run.status ?? "");
  const change = (id: string, next: RunChange) => {
    const run = started.get(id)!;
    run.view = applyRunChange(run.view, next);
    if (open === id) tell({ run_change: next });
  };

  /** The questions that are open, and what the run that asked does with an answer. */
  let asked: StandInQuestion[] = [];
  const goesOn = new Map<string, () => void>();
  /** The engine is gone while the first question is open. */
  const isPutAside = address.get("asks") === "paused";
  const begunElsewhere =
    address.get("asks") === "all" || isPutAside
      ? askedElsewhere(isPutAside).then((all) => void asked.unshift(...all))
      : Promise.resolve();
  const tellQuestions = () => tell({ questions: { questions: asked.map(({ line }) => line), answered: [], trouble: null } });
  const isAsked = (id: string) => asked.some(({ line }) => line.id === id);
  const noLonger = (gone: (id: string) => boolean) => {
    if (!asked.some(({ line }) => gone(line.id))) return;
    asked = asked.filter(({ line }) => !gone(line.id));
    tellQuestions();
  };
  /** The questions that a change of a run brings. */
  const askWhatIsNew = async (run: string, what: RunChange) => {
    const forms = await recordedForms();
    for (const { item } of what.steps?.put ?? []) {
      const id = item.question?.id;
      if (item.status !== "asks" || !id || isAsked(id)) continue;
      const form = forms.find(({ name }) => name === (item.name === "approve" ? "release" : "single"))!;
      const { name, document } = started.get(run)!.view.run;
      const more = { document, step: item.id, title: form.form.title, asked_at: new Date().toISOString() };
      const paused = isPutAside && run === ASKS ? { run_id: run, cannot_go_on: null, begins_again: [] } : null;
      asked.push({ line: { id, run, run_name: name, by_model: false, countdown: null, paused, ...more }, form });
      if (paused) change(run, { ...NOTHING_NEW, id: run, run: { ...started.get(run)!.view.run, status: "paused" } });
      tellQuestions();
    }
  };

  /** The step as it is now, in a run that was started here. */
  const rowNow = (run: string, id: string) => started.get(run)?.view.steps.find((step) => step.id === id);

  const list = async (): Promise<RunList> => {
    const recorded = await recordedRuns();
    const wentOn = started.has(WENT_ON) ? (await recordedTries()).line : null;
    const going = [...started.keys()].filter((id) => isGoing(id) || started.get(id)!.view.run.status === "paused");
    const over = recorded.list.lines.filter(({ id }) => !going.includes(id) && !dismissed.has(id));
    const lines: RunLine[] = going.map((id) => ({
      ...(id === WENT_ON && wentOn ? wentOn : recorded.running),
      id,
      started: started.get(id)!.view.run.started,
      name: started.get(id)!.view.run.name,
      document: started.get(id)!.view.run.document,
      status: started.get(id)!.view.run.status,
      questions: started.get(id)!.view.run.questions,
      group: started.get(id)!.view.run.status === "paused" ? ("paused" as const) : ("running" as const),
    }));
    const gone = started.get(ASKS)?.view.run;
    if (gone?.status === "went_on" && !dismissed.has(ASKS)) {
      const { status, went_on_in, name, document } = gone;
      lines.push({ ...recorded.running, id: ASKS, group: "finished", status, went_on_in, name, document, eta: null });
    }
    if (address.has("refused")) {
      const [status, failed_in] = ["failed", null] as const;
      const nothing = { tokens: "—", cost: null, effects: "—", eta: null, phases: [], model: null };
      const refused = [...started.keys()].filter((id) => !dismissed.has(id));
      const line = { ...recorded.running, ...nothing, group: "finished" as const, status, failed_in, error: REFUSED };
      const now = refused.map((id) => ({ ...line, id, name: started.get(id)!.view.run.name }));
      return { ...recorded.list, lines: [...now, ...over.filter(({ id }) => !refused.includes(id))] };
    }
    // Of a run of a terminal without files nothing is known but its question.
    const elsewhere = asked.flatMap(({ line }): RunLine[] => {
      if (line.run !== null) return [];
      const { run_name: name, document, asked_at } = line;
      const nothing = {
        model: null,
        tokens: "0",
        cost: null,
        effects: "",
        eta: null,
        phases: [],
        can_open: false,
        can_stop: false,
      };
      const [status, group] = line.paused ? (["paused", "paused"] as const) : (["waits", "running"] as const);
      return [
        {
          ...recorded.running,
          ...nothing,
          id: line.id.split("/")[0]!,
          name,
          document,
          status,
          group,
          started: asked_at,
          questions: 1,
        },
      ];
    });
    return { ...recorded.list, lines: [...lines, ...elsewhere, ...over] };
  };
  const tellList = async () => {
    if (listShown) tell({ runs: await list() });
  };

  const play = (id: string, recorded: RecordedRun, nth: number, now: number) => {
    const next = recorded.changes[nth];
    if (!next) return void tellList();
    const [at, what] = next;
    if (at > SILENT_AFTER && address.has("silent")) return;
    // What comes after an answer waits for it.
    const answer = what.steps?.put.find(({ item }) => item.question?.answered && isAsked(item.question.id ?? ""));
    if (answer) {
      const question = answer.item.question!.id!;
      return void goesOn.set(question, () => play(id === ASKS && isPutAside ? startAgain() : id, recorded, nth, at));
    }
    started.get(id)!.timer = setTimeout(
      () => {
        const begun = started.get(id)!.view.run.started!;
        const { goes_on_with, name } = started.get(id)!.view.run;
        const run = what.run && { ...begunNow(what.run, begun), id, goes_on_with, name };
        change(id, { ...what, id, run });
        started.get(id)!.at = at;
        const goOn = () => play(id, recorded, nth + 1, at);
        if (what.steps?.put.some(({ item }) => item.status === "asks")) void askWhatIsNew(id, what).then(goOn);
        else goOn();
      },
      (at - now) / speed,
    );
  };

  /** Another run goes on with the one that was put aside, from where that was. Answers with its id. */
  const startAgain = () => {
    const [id, before] = [nextOf(ASKS), started.get(ASKS)!];
    const head = before.view.run;
    const run = { ...head, id, name: "amber-falcon", status: "running" as const, goes_on_with: "misty-spruce" };
    started.set(id, { view: { ...before.view, run }, at: before.at });
    change(ASKS, { ...NOTHING_NEW, id: ASKS, run: { ...head, status: "went_on", went_on_in: run.name } });
    return id;
  };

  const begin = async (id: string, recorded: RecordedRun) => {
    clearTimeout(started.get(id)?.timer);
    noLonger((question) => asked.some(({ line }) => line.id === question && line.run === id));
    dismissed.delete(id);
    const begun = new Date().toISOString();
    const run = begunNow(recorded.first.run, begun);
    if (address.has("refused")) {
      const refused = { ...run, status: "failed" as const, ended: begun, time: "0.1s", error: REFUSED };
      started.set(id, { view: { ...recorded.first, run: refused, steps: [], timeline: [], story: [] }, at: 0 });
      return tellList();
    }
    started.set(id, { view: { ...recorded.first, run }, at: 0 });
    play(id, recorded, 0, 0);
    await tellList();
  };

  /** The one that goes on is there once it was started. */
  const recordedRun = async (id: string) =>
    id === WENT_ON && started.has(id)
      ? (await recordedTries()).go_on
      : (await recordedRuns()).runs[id === nextOf(ASKS) ? ASKS : id];

  const opened = async (run: string) => {
    const recorded = await recordedRun(run);
    if (!recorded || open !== run) throw new Error("This run isn't open");
    return recorded;
  };

  const questions = standInQuestions(
    () => asked,
    (id) => {
      noLonger((question) => question === id);
      void tellList();
      goesOn.get(id)?.();
      goesOn.delete(id);
    },
    address.has("asks"),
  );
  const unsupported = ONLY_IN_COF[address.get("unsupported") ?? ""] ?? [];
  const models = standInModels({ address, unsupported, own, ofRun: modelsOfRun, hasRun: () => started.size > 0 });
  return {
    ...models,
    ...questions,
    questions: () => begunElsewhere.then(() => questions.questions()),
    async forgetRun(runId) {
      const isOf = (id: string) => asked.some(({ line }) => line.id === id && line.paused?.run_id === runId);
      noLonger(isOf);
      const head = started.get(runId)?.view.run;
      if (head) change(runId, { ...NOTHING_NEW, id: runId, run: { ...head, status: "stopped" } });
      await tellList();
    },
    ...standInTries({ address, speed, tell, begin, readFile, runModel: models.runModel }),
    engines: async () => ({
      electricity: { version: "0.3.0", new_enough: true, starts_from_a_step: false, place: "~/.local/bin/electricity" },
      cof: COFS[address.get("cof") ?? "new"] ?? null,
    }),
    chooseElectricity: async () => null,
    async beforeRun(document) {
      const needs = address.has("needs")
        ? [
            { word: "shell", about: "runs programs on this computer", by: stepsOf(address.get("needs")) },
            { word: "network", about: "reaches other computers", by: ["page · http"] },
          ]
        : [];
      return {
        needs,
        settings: address.get("needs") === "many" ? SETTINGS : [],
        library: [],
        allowed: address.get("needs") === "many" ? [{ name: "learn/http", place: "comes with Circuitry" }] : [],
        not_found: [],
        not_read: address.get("needs") === "many" ? ["child.toon"] : [],
        not_fetched: [],
        must_fetch: false,
        asks: allowed.has(document) ? [] : needs.map(({ word }) => word),
        unsupported,
        error: address.has("refused") ? ERROR : null,
        inputs: await inputsOf(document),
        last: lastInputs.get(document) ?? {},
        model: await models.runModel(document),
      };
    },
    async startRun(document, inputs, options) {
      const untold = (await this.beforeRun(document)).asks.filter((need) => !options.allow.includes(need));
      if (untold.length > 0) throw new Error(`Nobody has allowed it yet to use ${untold.join(", ")}`);
      if (address.get("needs") === "long") throw new Error(`Nobody has allowed it yet to use ${LONG}`);
      allowed.add(document);
      lastInputs.set(document, Object.fromEntries(inputs.map(({ name, value }) => [name, value])));
      const { runs } = await recordedRuns();
      const isIt = ([id, run]: [string, RecordedRun]) =>
        run.first.run.document === document && (id === ASKS) === address.has("asks");
      const [id] = Object.entries(runs).find(isIt) ?? ["issue"];
      await begin(id, runs[id]!);
      return id;
    },
    async stopRun(id) {
      const run = started.get(id);
      if (!run || !isGoing(id)) throw new Error("The Studio didn't start this run, or it has ended");
      clearTimeout(run.timer);
      const { run: head, steps, timeline } = run.view;
      const ended = new Date(Date.parse(head.started ?? "") + run.at).toISOString();
      const cancelled = <T extends { status: StepStatus }>(list: T[]) => ({
        gone: [],
        put: list
          .filter((item) => item.status === "running" || item.status === "asks")
          .map((item) => ({ after: null, item: { ...item, status: "cancelled" as const } })),
      });
      const others = { passes: null, decisions: null, written: null, story: null };
      const stopped = { ...head, status: "stopped" as const, ended };
      change(id, { id, run: stopped, steps: cancelled(steps), timeline: cancelled(timeline), ...others });
      noLonger((question) => asked.some(({ line }) => line.id === question && line.run === id));
      await tellList();
    },
    goingRuns: async () => [...started.keys()].filter(isGoing),
    async dismissRun(id) {
      if (isGoing(id)) throw new Error("This run hasn't ended");
      dismissed.add(id);
      await tellList();
    },
    async lastRun(document) {
      const { runs } = await recordedRuns();
      const [id, run] = Object.entries(runs).find(([, run]) => run.last.run.document === document) ?? [];
      return id && run ? { id, is_going: isGoing(id), steps: run.did } : null;
    },
    async showRuns(shown) {
      listShown = shown;
      await tellList();
    },
    async openRun(id) {
      const view = started.get(id)?.view ?? (await recordedRun(id))?.last;
      if (!view) throw new Error("This run isn't there any more");
      open = id;
      tell({ run: view });
    },
    async closeRun() {
      open = null;
    },
    chooseRun: async () => "failed",
    async runDocument(run) {
      const { outline, last } = await opened(run);
      const file = ["issue.yml", "release.yml"].includes(last.run.document) ? last.run.document : null;
      return { outline, file, left_out: [] };
    },
    async runStep(run, id) {
      const [step, now] = [(await opened(run)).steps[id], rowNow(run, id)];
      if (!step || !now) return step ?? null;
      if (now.status !== "running" && now.status !== "asks")
        return now.status === step.row.status ? step : { ...step, ...UNDONE, row: now };
      // As much of the reply as was written by now.
      const { reply, row } = step;
      const written = (started.get(run)!.at - (now.started ?? 0)) / ((row.ended ?? 0) - (row.started ?? 0));
      const part = now.line === "writing" ? reply?.text.slice(0, Math.ceil(reply.text.length * Math.min(written, 1))) : null;
      return {
        ...step,
        ...UNDONE,
        prompt: step.prompt,
        reply: part ? { text: part, is_json: false } : null,
        is_part: true,
        wait: now.silent_since === null ? null : { since: now.silent_since, is_streamed: true, about: ABOUT_WAIT },
        row: now,
      };
    },
    async runValues(run, search) {
      const { values, value } = await opened(run);
      const has = ({ id, name }: Values["rows"][number]) =>
        (name + (id === null ? "" : (value[id]?.value?.text ?? ""))).toLowerCase().includes(search!.toLowerCase());
      const isAround = (id: string | null) =>
        values.rows.some((row) => !row.is_group && has(row) && row.id?.startsWith(`${id}.`));
      const isWanted = (row: Values["rows"][number]) => !search || (row.is_group ? isAround(row.id) : has(row));
      const isThere = (id: string | null) => {
        const row = id === null ? undefined : rowNow(run, id);
        return !row || (row.started !== null && (row.status !== "running" || row.kind !== "prompt"));
      };
      const rows = values.rows.filter(({ id }) => isThere(id));
      const missing = values.rows.filter((row) => !row.is_group && !rows.includes(row));
      return { ...values, count: values.count - missing.length, rows: rows.filter(isWanted) };
    },
    async runValue(run, id) {
      const value = (await opened(run)).value[id];
      return value ? { ...value, images: address.has("picture") && !value.images.length ? ["out/dot.png"] : value.images } : null;
    },
    runImage: async () => DOT,
    async onRunNews(hear) {
      listeners.push(hear);
    },
  };
}
