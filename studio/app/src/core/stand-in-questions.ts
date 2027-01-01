import type { Core, FieldDraft, FormField, LookedAt, OpenedQuestion, Questions, RecordedForm } from "./core";
import { labelAt } from "../questions/form-state";

/** What the core makes of the forms in `studio-core/tests/forms`. */
export async function recordedForms(): Promise<RecordedForm[]> {
  const { default: recorded } = await import("./recorded-forms.json");
  return recorded as RecordedForm[];
}

/** A form of the size that is still allowed, for how quick it is. */
export function bigForm(fields: number, options: number): RecordedForm {
  const field = (at: number): FormField => ({
    name: `f${at}`,
    question: `Question ${at + 1}`,
    kind: "text",
    options:
      at === 0
        ? Array.from({ length: options }, (_, n) => ({ label: `Option ${n + 1}`, description: null, preview: null }))
        : null,
    takes_own: false,
    is_ordered: false,
    lines: null,
    min: null,
    max: null,
    format: null,
    is_required: false,
    page: null,
  });
  const all = Array.from({ length: fields }, (_, at) => field(at));
  return {
    name: "big",
    form: { title: "A big form", details: "a line\n".repeat(28_000), is_single: false, fields: all },
    draft: all.map(() => ({ text: "", chosen: [], own: [], yes: null })),
    looked: { asked: all.map(() => true), problems: [] },
    when: all.map(() => null),
  };
}

const isEmpty = (field: FormField, draft: FieldDraft) =>
  !draft.text.trim() && draft.yes === null && draft.chosen.every((place) => !labelAt(field, draft, place));

/** The values that the `when` of the recorded forms compare with, by the places of the options. */
const VALUES: Record<string, string[]> = { release: ["publish", "change", "stop"], pull_request: ["open", "change", "stop"] };

/** As the core says it, as far as the recorded forms need it: `a == 'b'`, `a > 7`, and what is missing. */
export function lookLikeTheCore({ name, form, when }: RecordedForm, draft: FieldDraft[]): LookedAt {
  const isAsked = (at: number): boolean => {
    const [, field, sign, value] = /^(\w+) (==|>) '?(\w+)'?$/.exec(when[at] ?? "") ?? [];
    if (!field) return true;
    const other = draft[form.fields.findIndex((it) => it.name === field)]!;
    if (sign === ">") return Number(other.text) > Number(value);
    return VALUES[name]?.[other.chosen[0] ?? -1] === value;
  };
  const asked = form.fields.map((_, at) => isAsked(at));
  const problemOf = (field: FormField, at: number) => {
    const { is_required, kind, min, max } = field;
    const it = draft[at]!;
    if (isEmpty(field, it)) return is_required ? "needs an answer" : null;
    const isNumber = kind === "integer" || kind === "number";
    const number = Number(it.text);
    if (isNumber && Number.isNaN(number)) return `must be a number, not '${it.text}'`;
    if (isNumber && min !== null && number < min) return `must be at least ${min}, not ${it.text}`;
    if (isNumber && max !== null && number > max) return `must be at most ${max}, not ${it.text}`;
    const entries = it.chosen.filter((place) => labelAt(field, it, place)).length;
    if (kind === "list" && max !== null && entries > max) return `takes at most ${max}, not ${entries}`;
    return null;
  };
  const problems = form.fields.flatMap((field, at) => {
    const message = asked[at] ? problemOf(field, at) : null;
    return message ? [{ field: at, message }] : [];
  });
  return { asked, problems };
}

/** The run that goes on with a paused one. */
export const nextOf = (runId: string) => `${runId}-goes-on`;

type Asks = Pick<
  Core,
  | "questions"
  | "question"
  | "writeAnswer"
  | "putOff"
  | "answer"
  | "goOnWith"
  | "forgetRun"
  | "whatBecameOf"
  | "choosePath"
  | "previewForm"
>;

/** A question that waits in the stand-in, and what is done with its answer. */
export interface StandInQuestion {
  line: Questions["questions"][number];
  form: RecordedForm;
}

/** The document of a run that was put aside is another one by now. */
const CHANGED = "~/issue.yml has changed since. To go on all the same: cof run --resume elsewher --force";

/**
 * For `?asks=all`: runs of a terminal that nothing but their question is known of. With `isPaused` they aren't there
 * any more, and the second can't go on.
 */
export async function askedElsewhere(isPaused = false): Promise<StandInQuestion[]> {
  const forms = await recordedForms();
  const ago = (minutes: number) => new Date(Date.now() - minutes * 60_000).toISOString();
  const line = (at: number, document: string, step: string, form: string): StandInQuestion => {
    const recorded = forms.find(({ name }) => name === form)!;
    const other = { run: null, run_name: ["quiet-heron", "amber-finch"][at - 1]!, document, step, title: recorded.form.title };
    const fails = recorded.looked.problems.length > 0;
    const countdown = at === 1 ? { ends_at: isPaused ? null : ago(-20), left: 1200, fails } : null;
    const paused = isPaused ? { run_id: `elsewhere-${at}`, cannot_go_on: at === 2 ? CHANGED : null, begins_again: [] } : null;
    return {
      line: { ...other, id: `elsewhere-${at}/1`, asked_at: ago(12 / at), by_model: at === 2, countdown, paused },
      form: recorded,
    };
  };
  return [line(1, "trip.yml", "prime.plan", "pages"), line(2, "issue.yml", "prime.open_pr", "pull_request")];
}

/**
 * Stands in for the questions of runs. `open` has the ones that wait, and `onAnswer` hears of an answer that is
 * taken: it takes the question away. With `hasForm` a step in Write has one, too.
 */
export function standInQuestions(open: () => StandInQuestion[], onAnswer: (id: string) => void, hasForm = false): Asks {
  const drafts = new Map<string, FieldDraft[]>();
  const answered = new Set<string>();
  const find = (id: string) => {
    const found = open().find(({ line }) => line.id === id);
    if (!found) throw new Error("This question isn't open any more");
    return found;
  };
  return {
    questions: async () => ({ questions: open().map(({ line }) => line), answered: [], trouble: null }),
    async question(id): Promise<OpenedQuestion> {
      const { form, line } = find(id);
      if (line.paused?.cannot_go_on) throw new Error(`This run can't go on: ${line.paused.cannot_go_on}`);
      const kept = drafts.get(id);
      const draft = kept ?? form.draft;
      return { id, form: form.form, draft, is_begun: !!kept, looked: lookLikeTheCore(form, draft) };
    },
    async writeAnswer(id, draft) {
      drafts.set(id, draft);
      return lookLikeTheCore(find(id).form, draft);
    },
    putOff: async () => {},
    async answer(id, draft) {
      const looked = lookLikeTheCore(find(id).form, draft);
      if (looked.problems.length > 0) return { wrong: looked };
      const { paused } = find(id).line;
      answered.add(id);
      onAnswer(id);
      return paused ? { goes_on: nextOf(paused.run_id) } : "taken";
    },
    goOnWith: async (runId) => nextOf(runId),
    forgetRun: async () => {},
    whatBecameOf: async (id) => (answered.has(id) ? { answered: "in the Studio" } : "closed"),
    choosePath: async (_question, folder) => (folder ? "notes" : "notes/plan.md"),
    // The tool of the stand-in's `release.yml` asks as the recorded form does.
    async previewForm(path, _text, step, tried) {
      if (path !== "release.yml" || step !== "effects[1]" || !hasForm) return null;
      const form = (await recordedForms()).find(({ name }) => name === "release")!;
      const draft = tried ?? form.draft;
      return { form: form.form, draft, looked: lookLikeTheCore(form, draft), problems: [], is_open: true };
    },
  };
}
