import type {
  BeforeRun,
  Core,
  LastRun,
  Outline,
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
  ReturnType<typeof standInModels>;

const LONG = `${"hub:part/".repeat(222)}end`;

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

/** The recorded run that asks a person. It is in the list once it was started. */
const ASKS = "release";

/**
 * Stands in for the app's runs. A run that is started is the recorded one of a document with that
 * name, or else `issue`, and is played at the speed it had; `?speed=10` in the address makes it ten
 * times as fast. The others are over. With `?needs=yes` a document needs commands and the network
 * (`many` and `long` are for the size of the question, and a run of the second is refused),
 * and with `?unsupported=yes` electricity can't run it. With `?picture=yes` every value names a picture.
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
  const isGoing = (id: string) => ["starting", "running", "stopping"].includes(started.get(id)?.view.run.status ?? "");
  const change = (id: string, next: RunChange) => {
    const run = started.get(id)!;
    run.view = applyRunChange(run.view, next);
    if (open === id) tell({ run_change: next });
  };

  /** The step as it is now, in a run that was started here. */
  const rowNow = (run: string, id: string) => started.get(run)?.view.steps.find((step) => step.id === id);

  const list = async (): Promise<RunList> => {
    const recorded = await recordedRuns();
    const wentOn = started.has(WENT_ON) ? (await recordedTries()).line : null;
    const going = [...started.keys()].filter(isGoing);
    const over = recorded.list.lines.filter(({ id }) => !going.includes(id) && !dismissed.has(id) && id !== ASKS);
    const lines = going.map((id) => ({
      ...(id === WENT_ON && wentOn ? wentOn : recorded.running),
      id,
      started: started.get(id)!.view.run.started,
      name: started.get(id)!.view.run.name,
      document: started.get(id)!.view.run.document,
    }));
    return { ...recorded.list, lines: [...lines, ...over] };
  };
  const tellList = async () => {
    if (listShown) tell({ runs: await list() });
  };

  const play = (id: string, recorded: RecordedRun, nth: number, now: number) => {
    const next = recorded.changes[nth];
    if (!next) return void tellList();
    const [at, what] = next;
    started.get(id)!.timer = setTimeout(
      () => {
        const begun = started.get(id)!.view.run.started!;
        change(id, what.run ? { ...what, run: begunNow(what.run, begun) } : what);
        started.get(id)!.at = at;
        play(id, recorded, nth + 1, at);
      },
      (at - now) / speed,
    );
  };

  const begin = async (id: string, recorded: RecordedRun) => {
    clearTimeout(started.get(id)?.timer);
    dismissed.delete(id);
    const begun = new Date().toISOString();
    started.set(id, { view: { ...recorded.first, run: begunNow(recorded.first.run, begun) }, at: 0 });
    play(id, recorded, 0, 0);
    await tellList();
  };

  /** The one that goes on is there once it was started. */
  const recordedRun = async (id: string) =>
    id === WENT_ON && started.has(id) ? (await recordedTries()).go_on : (await recordedRuns()).runs[id];

  const opened = async (run: string) => {
    const recorded = await recordedRun(run);
    if (!recorded || open !== run) throw new Error("This run isn't open");
    return recorded;
  };

  const models = standInModels({ address, own, ofRun: modelsOfRun, hasRun: () => started.size > 0 });
  return {
    ...models,
    ...standInTries({ address, speed, tell, begin, readFile, runModel: models.runModel }),
    engines: async () => ({
      electricity: { version: "0.3.0", new_enough: true, place: "~/.local/bin/electricity" },
      cof: { version: "0.3.0", new_enough: true, place: "/usr/local/bin/cof" },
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
        unsupported: address.has("unsupported") ? ["The tool `git` isn't in electricity yet"] : [],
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
      const [id] = Object.entries(runs).find(([, run]) => run.first.run.document === document) ?? ["issue"];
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
          .filter((item) => item.status === "running")
          .map((item) => ({ after: null, item: { ...item, status: "cancelled" as const } })),
      });
      const others = { passes: null, decisions: null, written: null, story: null };
      const stopped = { ...head, status: "stopped" as const, ended };
      change(id, { id, run: stopped, steps: cancelled(steps), timeline: cancelled(timeline), ...others });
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
      return { outline, file: last.run.document === "issue.yml" ? "issue.yml" : null };
    },
    async runStep(run, id) {
      const [step, now] = [(await opened(run)).steps[id], rowNow(run, id)];
      if (!step || !now) return step ?? null;
      if (now.status !== "running") return now.status === step.row.status ? step : { ...step, ...UNDONE, row: now };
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
