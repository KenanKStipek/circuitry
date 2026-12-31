import type {
  BeforeStart,
  Core,
  EarlierLine,
  GoOnWith,
  ModelGroup,
  ModelList,
  RunLine,
  RunNews,
  RunOptions,
  StartNote,
  TryStep,
  TryView,
  TryWith,
} from "./core";
import type { RecordedRun } from "./stand-in-runs";

interface RecordedTries {
  /** `fix`, pass 2, `review` of the run `issue`. */
  step: TryStep;
  models: ModelList;
  before_try: BeforeStart;
  /** By the model, each view with the milliseconds after the try's start when it came. */
  tries: Record<string, [number, TryView][]>;
  before_go_on: BeforeStart;
  /** The run that goes on after that step, with "Approve." as its value. */
  go_on: RecordedRun;
  /** Its line in the list while it runs. */
  line: RunLine;
  /** The timeline of `issue` beside its own. */
  earlier_line: EarlierLine;
}

/** What `studio-core` says of the tries and the new run of `studio-core/tests/from-a-step`. */
export async function recordedTries(): Promise<RecordedTries> {
  const { default: recorded } = await import("./recorded-tries.json");
  return recorded as unknown as RecordedTries;
}

/** The run that goes on, by its folder in `from-a-step`. */
export const WENT_ON = "quiet-otter";

/** What there can be to say before a start, with `?notes=yes`. */
const NOTES: StartNote[] = [
  {
    key: "start:1",
    kind: "again",
    text: "room starts again from its first step. The last time that took 3 steps · 12.0s · 4.0 kt",
  },
  { key: "start:2", kind: "cleaned", text: "clean_up has run since, at the end of the earlier run: rm -rf ../agent-bench" },
  {
    key: "start:3",
    kind: "writes-over",
    text: "note runs again and uses the same name as the earlier run: notes-20261224_210943.txt. What is there can be written over",
  },
];

const AT_ONCE = 4;

/** Where the prompt of `review` is with `?prompt=file`. */
const IN_FILE = "prompts/review.md";

type Tries = Pick<
  Core,
  | "beforeGoOn"
  | "goOn"
  | "earlierLine"
  | "tryStepOf"
  | "beforeTry"
  | "tryStep"
  | "tries"
  | "goingTries"
  | "stopTry"
  | "closeTry"
  | "keep"
>;

interface Around {
  address: URLSearchParams;
  speed: number;
  tell: (news: RunNews) => void;
  /** Plays a run from its start. */
  begin: (id: string, recorded: RecordedRun) => Promise<void>;
  readFile: (path: string) => Promise<string>;
  /** The model that a run of the document has. */
  runModel: Core["runModel"];
}

/** The models that the core knows for a try, with those of the run itself. */
export const modelsOfRun = async (): Promise<ModelGroup[]> => (await recordedTries()).models.groups;

/** With `?failed=yes`, what comes of `qwen4` instead of a reply. */
const failedOf = (view: TryView): TryView => {
  const { question } = view.came;
  const nothing = { reply: null, tokens: null, cost: null, is_part: false, time: "2.1s" };
  const unasked = question && { ...question, answer: null, is_yes: null, leads: null };
  const error = "ollama: 500: model requires more system memory (11.2 GiB) than is available (8.4 GiB)";
  return { ...view, status: "failed", doing: null, came: { ...view.came, ...nothing, question: unasked, error } };
};

const isGoing = ({ status }: TryView) => status === "waits" || status === "runs" || status === "stopping";

/**
 * Stands in for the app's tries of `review` in pass 2 of the run `issue`, and for the run that goes
 * on there. The other passes say the same. Any model but `qwen4` says what `molmo3:8b` said. With `?tries=yes` both are over, as in
 * `design/try.png`, with `?failed=yes` that of `qwen4` fails, and with `?notes=yes` there is something to say yes to before a start. With
 * `?prompt=file` its prompt is in `prompts/review.md`, which a test puts there.
 */
export function standInTries({ address, speed, tell, begin, readFile, runModel }: Around): Tries {
  const all: { view: TryView; timer?: ReturnType<typeof setTimeout> }[] = [];
  let isFilled = !address.has("tries");
  const endOf = (plays: [number, TryView][]) => {
    const view = plays.at(-1)![1];
    return address.has("failed") && view.came.model === "qwen4" ? failedOf(view) : view;
  };
  const filled = async () => {
    if (!isFilled) {
      isFilled = true;
      const { tries } = await recordedTries();
      all.push(...Object.values(tries).map((plays) => ({ view: endOf(plays) })));
    }
    return all;
  };
  const asked = (before: BeforeStart): BeforeStart =>
    address.has("notes") ? { ...before, notes: NOTES, asks: NOTES.map(({ key }) => key) } : before;
  const checked = (before: BeforeStart, { allow }: RunOptions) => {
    if (before.cannot) throw new Error(before.cannot.text);
    const untold = before.notes.find(({ key }) => !allow.includes(key));
    if (untold) throw new Error(untold.text);
  };
  const isInFile = address.get("prompt") === "file";
  const stepOf = async (run: string, step: string): Promise<TryStep> => {
    const recorded = (await recordedTries()).step;
    const pass = /^(.*)\.iter_(\d+)\.review$/.exec(step);
    if (run !== recorded.run || !pass || !recorded.step.startsWith(`${pass[1]}.iter_`))
      throw new Error("There is no recording of this step");
    const names = recorded.names.map((name) => (name === "pass 2" ? `pass ${Number(pass[2]) + 1}` : name));
    if (!isInFile) return { ...recorded, step, names };
    return { ...recorded, step, names, prompt: { file: IN_FILE, line: 1, text: await readFile(IN_FILE) } };
  };
  const beforeTry = async (run: string, step: string): Promise<BeforeStart> => {
    await stepOf(run, step);
    return asked((await recordedTries()).before_try);
  };
  const beforeGoOn = async (run: string, step: string, value: GoOnWith): Promise<BeforeStart> => {
    await stepOf(run, step);
    const it = typeof value === "object" && value.try !== undefined ? await find(value.try) : null;
    if (it && it.view.status !== "done") throw new Error("This try has no reply to go on with");
    const before = (await recordedTries()).before_go_on;
    return asked({ ...before, run: { ...before.run, model: await runModel("issue.yml") } });
  };
  const find = async (id: string) => {
    const it = (await filled()).find(({ view }) => view.id === id);
    if (!it) throw new Error("This try isn't there any more");
    return it;
  };

  return {
    tryStepOf: stepOf,
    beforeTry,
    beforeGoOn,
    async tryStep(run, step, changed, options) {
      const recorded = await stepOf(run, step);
      checked(await beforeTry(run, step), options);
      if ((await filled()).filter(({ view }) => isGoing(view)).length >= AT_ONCE)
        throw new Error("Four tries go already. Stop one, or wait for its end");
      const { tries, models } = await recordedTries();
      const { provider, model } = changed.model ?? recorded.as_it_ran;
      const plays = tries[model ?? ""] ?? tries["molmo3:8b"]!;
      const known = models.groups
        .flatMap(({ models }) => models)
        .find((choice) => choice.provider === provider && choice.model === model);
      const id = `try-${crypto.randomUUID()}`;
      const started = new Date().toISOString();
      const asTried = (view: TryView): TryView => ({
        ...view,
        id,
        step,
        started,
        prompt: changed.prompt ?? recorded.prompt?.text ?? null,
        came: { ...view.came, provider, model, line: known?.line ?? `${provider} / ${model}` },
      });
      const it: (typeof all)[number] = { view: asTried(plays[0]![1]) };
      all.push(it);
      const play = (nth: number) => {
        const [at, view] = plays[nth]!;
        const next = plays[nth + 1];
        it.view = asTried(next ? view : endOf(plays));
        tell({ try: it.view });
        if (next) it.timer = setTimeout(() => play(nth + 1), (next[0] - at) / speed);
      };
      play(0);
      return id;
    },
    tries: async (run) => (await filled()).map(({ view }) => view).filter((view) => view.run === run),
    goingTries: async () => all.filter(({ view }) => isGoing(view)).map(({ view }) => view.id),
    async stopTry(id) {
      const it = await find(id);
      if (!isGoing(it.view)) throw new Error("This try has ended");
      clearTimeout(it.timer);
      it.view = { ...it.view, status: "stopped", doing: null };
      tell({ try: it.view });
    },
    async closeTry(id) {
      const it = await find(id);
      clearTimeout(it.timer);
      all.splice(all.indexOf(it), 1);
    },
    async goOn(run, step, value, options) {
      checked(await beforeGoOn(run, step, value), options);
      await begin(WENT_ON, (await recordedTries()).go_on);
      return WENT_ON;
    },
    earlierLine: async (run) => (run === WENT_ON ? (await recordedTries()).earlier_line : null),
    async keep(run, step, changed: TryWith, open) {
      const { prompt, document } = await stepOf(run, step);
      if (isInFile) return { files: changed.prompt === null ? [] : [{ path: IN_FILE, text: changed.prompt }], notes: [] };
      const before = open.find(({ path }) => path === document)?.text ?? (await readFile(document));
      const lines = (text: string, indent: string) => text.replace(/^(?=.)/gm, indent);
      const indent = " ".repeat(14);
      let text = before;
      if (changed.prompt !== null) text = text.replace(lines(prompt!.text, indent), () => lines(changed.prompt!, indent));
      const isSame = changed.prompt === null || changed.prompt === prompt!.text || text !== before;
      if (changed.model) {
        const { provider, model } = changed.model;
        text = text.replace(
          /^( *)name: review\n/m,
          (all, space) => `${all}${space}provider: ${provider}\n${space}model: ${model}\n`,
        );
      }
      const place = "triage › fix › pass 2 › review";
      const notes = isSame ? [] : [`The prompt of ${place} in ${document} has changed since this run. Yours takes its place`];
      return { files: text === before ? [] : [{ path: document, text }], notes };
    },
  };
}
