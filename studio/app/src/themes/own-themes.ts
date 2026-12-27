import { createSignal } from "solid-js";
import type { Core, DraftTheme, Theme, Themes, Version } from "../core/core";

/** What is asked before something is done to a theme of one's own. */
export type ThemeQuestion =
  | { kind: "name"; title: string; button: string; first: string; act: (name: string) => Promise<void> }
  | { kind: "delete"; theme: Theme }
  /** Saving would lose the comments in the theme's file. */
  | { kind: "comments"; name: string };

/** Whether the disk still has the file that is being changed here. */
export type OnDisk = "same" | "changed" | "gone";

type Colors = Record<string, string>;
type Draft = {
  name: string;
  base: string;
  /** The colors that the theme gives itself. */
  given: Colors;
  /** What the file had when it was read or written last. */
  seen: Version | null;
  /** As the core drew it last. */
  theme: Theme;
};

export type OwnThemesStart = { core: Core; themes: Themes; failed: (error: unknown) => void };

const givenIn = (theme: Theme): Colors =>
  Object.fromEntries((theme.own?.roles ?? []).filter(({ own }) => own).map(({ role, color }) => [role, color]));

const isSame = (a: Colors, b: Colors) =>
  Object.keys(a).length === Object.keys(b).length && Object.entries(a).every(([role, color]) => b[role] === color);

/** Every theme there is, and the one of the person's own that is being changed. */
export function createOwnThemes({ core, themes: first, failed }: OwnThemesStart) {
  // The themes and the draft are plain values. The signals below are what the page shows of them.
  let themes = first;
  let draft: Draft | null = null;
  /** The person's own themes, as they were when their files were right last. */
  const lastRight = new Map<string, Theme>();
  let asks = 0;
  let answered = 0;
  /** The last thing that the core was asked about the files. */
  let lastTurn: Promise<unknown> = Promise.resolve();
  /** What goes on once the draft is saved. */
  let next: (() => void) | undefined;

  const [all, setAll] = createSignal(themes);
  const [shownDraft, setShownDraft] = createSignal<Draft | null>(null);
  const [asked, setAsked] = createSignal<ThemeQuestion | null>(null);

  const publish = () => {
    setAll(themes);
    setShownDraft(draft && { ...draft });
  };
  const take = (now: Themes) => {
    themes = now;
    for (const theme of now.themes) if (theme.own) lastRight.set(theme.name, theme);
    publish();
  };
  take(themes);

  /** Asks for the themes one after the other, so that an older list never takes the place of a newer one. */
  const inTurn = <T>(ask: () => Promise<T>): Promise<T> => {
    const answer = lastTurn.then(ask);
    lastTurn = answer.catch(() => {});
    return answer;
  };

  const find = (name: string) => themes.themes.find((theme) => theme.name === name);
  const problemOf = (now: Themes, name: string) => now.problems.find((problem) => problem.name === name);
  const versionIn = (now: Themes, name: string): Version | null =>
    now.themes.find((theme) => theme.name === name)?.own?.version ?? problemOf(now, name)?.version ?? null;

  const asDraft = ({ name, base, given }: Draft): DraftTheme => ({ name, base, colors: given });

  const redraw = async (changed: Draft) => {
    draft = changed;
    publish();
    const ask = ++asks;
    try {
      const drawn = await core.drawTheme(asDraft(changed));
      // While a color is dragged, each answer shows, but never an older one after a newer one.
      if (ask < answered || draft?.name !== changed.name) return;
      answered = ask;
      const own = draft.theme.own && { ...draft.theme.own, roles: drawn.roles };
      draft = { ...draft, theme: { ...draft.theme, dark: drawn.dark, colors: drawn.colors, own } };
      publish();
    } catch (error) {
      failed(error);
    }
  };

  const drop = () => {
    draft = null;
    // An answer that is still on its way is about nothing any more.
    answered = ++asks;
    next = undefined;
    publish();
  };

  const write = async () => {
    const [sent, then] = [draft, next];
    next = undefined;
    if (!sent) return;
    try {
      const { saved, themes: now } = await inTurn(() => core.saveTheme(asDraft(sent), sent.seen));
      if (saved && draft?.name === sent.name) {
        // Changed again meanwhile, it stays open.
        draft = isSame(draft.given, sent.given) ? null : { ...draft, seen: versionIn(now, sent.name) };
      }
      take(now);
      if (saved) then?.();
    } catch (error) {
      failed(error);
    }
  };

  /** Saves the draft and goes on with `then`, unless there is something to ask first. */
  const save = async (then?: () => void) => {
    next = then;
    if (!draft) {
      drop();
      then?.();
      return;
    }
    const { name } = draft;
    const onDisk = find(name)?.own ?? problemOf(themes, name);
    if (onDisk?.has_comments) setAsked({ kind: "comments", name });
    else await write();
  };

  const freeName = (wanted: string) => {
    const taken = new Set([...themes.themes, ...themes.problems].map(({ name }) => name?.toLowerCase()));
    let name = wanted;
    for (let number = 2; taken.has(name.toLowerCase()); number++) name = `${wanted}-${number}`;
    return name;
  };

  return {
    all,
    /** What is asked now, if something is. */
    asked,
    stopAsking() {
      next = undefined;
      setAsked(null);
    },
    /** The name of the theme with changes that aren't saved. */
    edited: () => shownDraft()?.name ?? null,
    /** What the disk has of it. */
    onDisk(): OnDisk {
      const now = shownDraft();
      const version = now && versionIn(all(), now.name);
      if (!now || version === now.seen) return "same";
      return version === null ? "gone" : "changed";
    },
    /** A theme as the window shows it: with the changes that aren't saved, and as it was while its file has a mistake. */
    find(name: string): Theme | undefined {
      const now = shownDraft();
      if (now?.name === name) return now.theme;
      const found = all().themes.find((theme) => theme.name === name);
      return found ?? (problemOf(all(), name) ? lastRight.get(name) : undefined);
    },
    /** The color that a role has now, before the core has drawn it. */
    given: (role: string) => shownDraft()?.given[role],

    /** Gives a role a color of its own, or with null lets it go again. */
    async setColor(theme: Theme, role: string, color: string | null) {
      if (!theme.own) return;
      const { base, version } = theme.own;
      const before: Draft =
        draft?.name === theme.name ? draft : { name: theme.name, base, given: givenIn(theme), seen: version, theme };
      const { [role]: _old, ...others } = before.given;
      const given = color === null ? others : { ...others, [role]: color };
      const saved = find(theme.name);
      if (saved?.own?.version === before.seen && isSame(given, givenIn(saved!))) return drop();
      await redraw({ ...before, given });
    },
    save,
    /** Saves although the comments in the file are lost. */
    saveAnyway() {
      setAsked(null);
      return write();
    },
    /** Gives up the changes. The theme is what the disk has. */
    discard: drop,
    /** Writes over what another program wrote, which the person has been told of. */
    async keepMine() {
      if (!draft) return;
      draft = { ...draft, seen: versionIn(themes, draft.name) };
      publish();
      await save();
    },
    /** Reads the disk again. Another program can change a theme too. */
    async look() {
      try {
        const now = await inTurn(() => core.lookAtThemes());
        if (now) take(now);
      } catch (error) {
        failed(error);
      }
    },

    /** Asks for a name and makes a theme that looks like this one. The changes that aren't saved go into it. */
    askCopy(title: string, from: Theme, made: (theme: Theme) => void) {
      const isDraft = draft?.name === from.name;
      const given = isDraft ? draft!.given : givenIn(from);
      const act = async (name: string) => {
        take(await inTurn(() => core.createTheme({ name, base: from.own?.base ?? from.name, colors: given })));
        if (isDraft) drop();
        setAsked(null);
        made(find(name)!);
      };
      const first = freeName(from.own ? `${from.name}-copy` : `my-${from.name}`);
      setAsked({ kind: "name", title, button: "Make It", first, act });
    },
    askRename({ name }: Theme, renamed: (to: string) => void) {
      const act = async (to: string) => {
        if (to !== name) {
          const now = await inTurn(() => core.renameTheme(name, to));
          if (draft?.name === name) draft = { ...draft, name: to, theme: { ...draft.theme, name: to, title: to } };
          take(now);
          renamed(to);
        }
        setAsked(null);
      };
      setAsked({ kind: "name", title: "Rename the Theme", button: "Rename", first: name, act });
    },
    askDelete: (theme: Theme) => setAsked({ kind: "delete", theme }),
    async delete({ name }: Theme) {
      const now = await inTurn(() => core.deleteTheme(name));
      if (draft?.name === name) drop();
      lastRight.delete(name);
      take(now);
      setAsked(null);
    },
  };
}

export type OwnThemes = ReturnType<typeof createOwnThemes>;
