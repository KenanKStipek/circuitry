import { createSignal } from "solid-js";
import type { FieldDraft, Form, FormField, LookedAt } from "../core/core";

/** So long nobody types before the core looks at it. */
export const PAUSE_MS = 150;
/** Up to so many options are all shown. More of them are a list to search in. */
export const FEW = 8;

export type FormPage = { name: string; fields: number[] };

/** The pages in the order in which their first fields come. A form without any has one, without a name. */
export function pagesOf(fields: FormField[]): FormPage[] {
  const pages: FormPage[] = [];
  fields.forEach(({ page }, at) => {
    const name = page ?? "";
    const known = pages.find((other) => other.name === name);
    if (known) known.fields.push(at);
    else pages.push({ name, fields: [at] });
  });
  return pages;
}

const byPlace = (one: number, other: number) => one - other;

/** What stands at a place: an option's label, or after the options an answer of one's own. */
export const labelAt = ({ options }: FormField, { own }: FieldDraft, place: number): string =>
  options![place]?.label ?? own[place - options!.length]?.trim() ?? "";

/** What the answer to a field is, for a person: the labels of what is chosen, or what is typed. */
export function answerText(field: FormField, draft: FieldDraft): string {
  const { text, chosen, yes } = draft;
  if (yes !== null) return yes ? "yes" : "no";
  if (!field.options) return text.trim();
  const places = field.is_ordered ? chosen : chosen.toSorted(byPlace);
  const labels = places.map((place) => labelAt(field, draft, place));
  return labels.filter(Boolean).join(", ");
}

/** The draft after somebody chose what is at a place, or let go of it. */
export function choose(field: FormField, draft: FieldDraft, place: number): FieldDraft {
  if (field.kind !== "list") return { ...draft, chosen: [place] };
  const without = draft.chosen.filter((other) => other !== place);
  if (without.length < draft.chosen.length) return { ...draft, chosen: without };
  const chosen = [...draft.chosen, place];
  return { ...draft, chosen: field.is_ordered ? chosen : chosen.toSorted(byPlace) };
}

/** The draft after somebody wrote the answer of their own that is at `nth`, which chooses it. */
export function writeOwn(field: FormField, draft: FieldDraft, nth: number, text: string): FieldDraft {
  const place = field.options!.length + nth;
  const written = { ...draft, own: draft.own.toSpliced(nth, 1, text) };
  return draft.chosen.includes(place) ? written : choose(field, written, place);
}

/** The same places with one of them moved by so many. */
export function moved(chosen: number[], place: number, by: number): number[] {
  const from = chosen.indexOf(place);
  const to = Math.min(Math.max(from + by, 0), chosen.length - 1);
  if (from < 0 || from === to) return chosen;
  return chosen.toSpliced(from, 1).toSpliced(to, 0, place);
}

export type FormStart = {
  form: Form;
  draft: FieldDraft[];
  looked: LookedAt;
  /** Keeps the draft, and says what is asked and what is wrong with it. */
  write: (draft: FieldDraft[]) => Promise<LookedAt>;
  failed: (error: unknown) => void;
};

/**
 * What somebody writes into a form. It is on the page at once, and the core looks at it a moment later: one look
 * after the other, so that an older one never counts over a newer one.
 */
export function createFormState({ form, draft: first, looked: before, write, failed }: FormStart) {
  // Plain values, for a signal has its new value only later.
  let now = first;
  let known = before;
  let edits = 0;
  let written = 0;
  let isOver = false;
  let timer: ReturnType<typeof setTimeout> | undefined;
  let busy: Promise<void> | null = null;
  let at = 0;
  const seen = new Set<number>();
  const pages = pagesOf(form.fields);

  const [draft, setDraft] = createSignal(first);
  const [looked, setLooked] = createSignal(before);
  const [touched, setTouched] = createSignal<ReadonlySet<number>>(new Set());
  const [page, setPage] = createSignal(0);
  /** The field that gets the focus. A new object each time. */
  const [toField, setToField] = createSignal<{ field: number | null } | null>(null);

  const take = (answer: LookedAt) => {
    known = answer;
    setLooked(answer);
  };
  /** Until the core has seen the newest. */
  const tell = (): Promise<void> => {
    clearTimeout(timer);
    if (isOver || (busy === null && written === edits)) return Promise.resolve();
    busy ??= (async () => {
      try {
        while (written !== edits && !isOver) {
          const mine = edits;
          const answer = await write(now);
          written = mine;
          take(answer);
        }
      } catch (error) {
        written = edits;
        if (!isOver) failed(error);
      } finally {
        busy = null;
      }
    })();
    return busy;
  };
  const touch = (...fields: number[]) => {
    if (fields.every((field) => seen.has(field))) return;
    for (const field of fields) seen.add(field);
    setTouched(new Set(seen));
  };
  const change = (field: number, part: Partial<FieldDraft>, isTyped = false) => {
    now = now.with(field, { ...now[field]!, ...part });
    edits += 1;
    setDraft(now);
    clearTimeout(timer);
    if (isTyped) timer = setTimeout(() => void tell(), PAUSE_MS);
    else void tell();
  };

  const problemsIn = (fields: number[]) => known.problems.filter(({ field }) => field !== null && fields.includes(field));
  const hasFields = (page: FormPage) => page.fields.some((field) => known.asked[field]);
  const isLast = () => pages.length === 1 || at === pages.length;
  const show = (page: number) => {
    at = page;
    setPage(page);
  };
  /** Shows where something is wrong, and gives it the focus. */
  const goToProblem = (field: number) => {
    show(pages.findIndex(({ fields }) => fields.includes(field)));
    setToField({ field });
  };
  const go = (by: 1 | -1) => {
    let next = at + by;
    while (next >= 0 && next < pages.length && !hasFields(pages[next]!)) next += by;
    if (next < 0 || (pages.length === 1 && next > 0) || next > pages.length) return;
    show(next);
    setToField({ field: pages[next]?.fields.find((field) => known.asked[field]) ?? null });
  };

  return {
    form,
    /** The pages by their names. After them comes the last look, if there is more than one. */
    pages,
    draft,
    /** The draft as it is now, for whoever sends it. */
    newest: () => now,
    looked,
    page,
    isLast: () => pages.length === 1 || page() === pages.length,
    isAsked: (field: number) => looked().asked[field] ?? true,
    /** What is wrong with a field, once somebody has been there. */
    problem: (field: number) =>
      touched().has(field) ? (looked().problems.find((problem) => problem.field === field)?.message ?? null) : null,
    /** What is wrong with the answer as a whole. */
    problemOfAll: () => looked().problems.find(({ field }) => field === null)?.message ?? null,
    toField,
    change,
    choose: (field: number, place: number) => change(field, choose(form.fields[field]!, now[field]!, place)),
    move: (field: number, place: number, by: number) => {
      const chosen = moved(now[field]!.chosen, place, by);
      if (chosen !== now[field]!.chosen) change(field, { chosen });
    },
    touch,
    tell,
    /** Whether somebody has changed something here. */
    isWritten: () => edits > 0,
    showPage: (page: number) => {
      show(page);
      setToField({ field: pages[page]?.fields.find((field) => known.asked[field]) ?? null });
    },
    back: () => go(-1),
    /** Goes to the next page, unless something is wrong on this one. On the last it answers whether all is right. */
    async next(): Promise<boolean> {
      await tell();
      const fields = isLast() ? form.fields.map((_, field) => field) : pages[at]!.fields;
      touch(...fields);
      const wrong = problemsIn(fields)[0];
      if (wrong) goToProblem(wrong.field!);
      else if (!isLast()) go(1);
      else return known.problems.length === 0;
      return false;
    },
    /** What the run said of an answer that was sent. */
    refused(answer: LookedAt) {
      take(answer);
      touch(...form.fields.keys());
      const wrong = answer.problems.find(({ field }) => field !== null);
      if (wrong) goToProblem(wrong.field!);
    },
    /** From now on nothing is written, or, with false, it is again. */
    stop(stopped = true) {
      isOver = stopped;
      clearTimeout(timer);
    },
  };
}

export type FormState = ReturnType<typeof createFormState>;
