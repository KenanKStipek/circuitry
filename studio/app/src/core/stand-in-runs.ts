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

interface RecordedRun {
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
}

/** The runs of `studio-core/tests/runs`, as the app would tell of them. */
export async function recordedRuns(): Promise<Recorded> {
  const { default: recorded } = await import("./recorded-runs.json");
  return recorded as unknown as Recorded;
}

type Runs = Pick<
  Core,
  | "engines"
  | "chooseElectricity"
  | "beforeRun"
  | "startRun"
  | "stopRun"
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
  | "onRunNews"
>;

/**
 * Stands in for the app's runs. A run that is started is the recorded one of a document with that
 * name, or else `issue`, and is played at the speed it had; `?speed=10` in the address makes it ten
 * times as fast. The others are over. With `?needs=yes` a document needs commands and the network,
 * and with `?unsupported=yes` electricity can't run it.
 */
export function standInRuns(address: URLSearchParams, inputsOf: (document: string) => Promise<BeforeRun["inputs"]>): Runs {
  const speed = Number(address.get("speed") ?? 1);
  const listeners: ((news: RunNews) => void)[] = [];
  /** The runs that were started here, with how each one is now. */
  const started = new Map<string, { view: RunView; at: number; timer?: ReturnType<typeof setTimeout> }>();
  const dismissed = new Set<string>();
  const allowed = new Set<string>();
  const lastInputs = new Map<string, Record<string, string>>();
  let open: string | null = null;
  let listShown = false;

  const tell = (news: RunNews) => listeners.forEach((hear) => hear(news));
  const isGoing = (id: string) => ["starting", "running", "stopping"].includes(started.get(id)?.view.run.status ?? "");
  const change = (id: string, next: RunChange) => {
    const run = started.get(id)!;
    run.view = applyRunChange(run.view, next);
    if (open === id) tell({ run_change: next });
  };

  const list = async (): Promise<RunList> => {
    const recorded = await recordedRuns();
    const going = [...started.keys()].filter(isGoing);
    const over = recorded.list.lines.filter(({ id }) => !going.includes(id) && !dismissed.has(id));
    const lines = going.map((id) => ({
      ...recorded.running,
      id,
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
        change(id, what);
        started.get(id)!.at = at;
        play(id, recorded, nth + 1, at);
      },
      (at - now) / speed,
    );
  };

  const opened = async (run: string) => {
    const recorded = (await recordedRuns()).runs[run];
    if (!recorded || open !== run) throw new Error("This run isn't open");
    return recorded;
  };

  return {
    engines: async () => ({
      electricity: { version: "0.3.0", new_enough: true, place: "~/.local/bin/electricity" },
      cof: { version: "0.3.0", new_enough: true, place: "/usr/local/bin/cof" },
    }),
    chooseElectricity: async () => null,
    async beforeRun(document) {
      const needs = address.has("needs")
        ? [
            { word: "shell", about: "runs programs on this computer", by: ["tests · shell"] },
            { word: "network", about: "reaches other computers", by: ["page · http"] },
          ]
        : [];
      return {
        needs,
        asks: needs.length > 0 && !allowed.has(document),
        unsupported: address.has("unsupported") ? ["The tool `git` isn't in electricity yet"] : [],
        inputs: await inputsOf(document),
        last: lastInputs.get(document) ?? {},
      };
    },
    async startRun(document, inputs, options) {
      if (address.has("needs") && !allowed.has(document) && !options.allow) {
        throw new Error("Nobody has allowed it yet to use shell, network");
      }
      allowed.add(document);
      lastInputs.set(document, Object.fromEntries(inputs.map(({ name, value }) => [name, value])));
      const { runs } = await recordedRuns();
      const [id] = Object.entries(runs).find(([, run]) => run.first.run.document === document) ?? ["issue"];
      const recorded = runs[id]!;
      clearTimeout(started.get(id)?.timer);
      dismissed.delete(id);
      started.set(id, { view: recorded.first, at: 0 });
      play(id, recorded, 0, 0);
      await tellList();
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
      const { runs } = await recordedRuns();
      const view = started.get(id)?.view ?? runs[id]?.last;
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
    runStep: async (run, id) => (await opened(run)).steps[id] ?? null,
    runValues: async (run) => (await opened(run)).values,
    runValue: async (run, id) => (await opened(run)).value[id] ?? null,
    async onRunNews(hear) {
      listeners.push(hear);
    },
  };
}
