import { settle } from "@ui-sdk/core/testing";
import { describe, expect, it, vi } from "vitest";
import type { Core, DrawnTheme } from "../core/core";
import { drawLikeOsi, standInThemes } from "../core/stand-in-themes";
import { createOwnThemes } from "./own-themes";

/** The stand-in's themes with one of the person's own, `ink`. */
async function start(
  core: Partial<Core> | ((folder: ReturnType<typeof standInThemes>) => Partial<Core>) = {},
  file = 'base = "nord"\n',
) {
  const failed = vi.fn();
  const folder = standInThemes();
  const files = (window as unknown as { studioThemes: Map<string, string> }).studioThemes;
  files.set("ink", file);
  const themes = await folder.themes();
  const other = typeof core === "function" ? core(folder) : core;
  const own = createOwnThemes({ core: { ...folder, ...other } as Core, themes, failed });
  const set = async (role: string, color: string | null) => {
    await own.setColor(own.find("ink")!, role, color);
    await settle();
  };
  return { own, files, failed, set };
}

describe("a theme that is being changed", () => {
  it("is as saved once the same colors are chosen again", async () => {
    const { own, set } = await start();
    await set("text", "#ffffff");
    expect(own.edited()).toBe("ink");
    await set("text", null);
    expect(own.edited()).toBeNull();
    expect(own.find("ink")!.colors.text).toBe("#d8dee9");
  });

  it("never goes back to an older color while one drags", async () => {
    const answers: (() => void)[] = [];
    const drawTheme: Core["drawTheme"] = (draft) =>
      new Promise<DrawnTheme>((resolve) => answers.push(() => resolve(drawLikeOsi(draft))));
    const { own } = await start({ drawTheme });
    const ink = own.find("ink")!;
    const colors = ["#111111", "#222222", "#333333"];
    for (const color of colors) void own.setColor(ink, "text", color);
    const answer = async (at: number) => {
      answers[at]!();
      await settle();
      return own.find("ink")!.colors.text;
    };
    expect(await answer(1)).toBe("#222222");
    expect(await answer(0)).toBe("#222222");
    expect(own.given("text")).toBe("#333333");
    expect(await answer(2)).toBe("#333333");
  });

  it("keeps what is changed while it is saved", async () => {
    let write = () => {};
    const { own, files, set } = await start((folder) => ({
      saveTheme: async (draft, seen) => {
        await new Promise<void>((resolve) => (write = resolve));
        return folder.saveTheme(draft, seen);
      },
    }));
    await set("text", "#ffffff");
    void own.save();
    await set("text", "#eeeeee");
    write();
    await settle();
    expect(files.get("ink")).toContain("#ffffff");
    expect([own.edited(), own.onDisk(), own.given("text")]).toEqual(["ink", "same", "#eeeeee"]);
  });

  it("goes on with what was wanted only once it is saved", async () => {
    const { own, files, set } = await start();
    const then = vi.fn();
    await set("text", "#ffffff");
    files.set("ink", 'base = "dracula"\n');
    await own.save(then);
    await settle();
    expect(then).not.toHaveBeenCalled();
    expect(own.onDisk()).toBe("changed");
    await own.keepMine();
    await settle();
    expect(own.onDisk()).toBe("same");
    await set("text", "#eeeeee");
    await own.save(then);
    expect(then).toHaveBeenCalledTimes(1);
  });

  it("can be written again when its file is gone", async () => {
    const { own, files, set } = await start();
    await set("text", "#ffffff");
    files.delete("ink");
    await own.look();
    await settle();
    expect(own.onDisk()).toBe("gone");
    await own.keepMine();
    expect(files.get("ink")).toContain("#ffffff");
  });

  it("asks before the comments in its file go, and then goes on", async () => {
    const { own, files, set } = await start({}, '# mine\nbase = "nord"\n');
    const then = vi.fn();
    await set("text", "#ffffff");
    await own.save(then);
    await settle();
    expect(own.asked()?.kind).toBe("comments");
    expect(files.get("ink")).toContain("# mine");
    await own.saveAnyway();
    await settle();
    expect(files.get("ink")).not.toContain("# mine");
    expect(then).toHaveBeenCalledTimes(1);
  });

  it("asks for them too when the file has a mistake now", async () => {
    const { own, files, set } = await start();
    await set("text", "#ffffff");
    const theirs = '# for the evening\nbase = "nord"\naccnt = "#ffffff"\n';
    files.set("ink", theirs);
    await own.look();
    await settle();
    expect(own.onDisk()).toBe("changed");
    await own.keepMine();
    await settle();
    expect(own.asked()).toEqual({ kind: "comments", name: "ink" });
    expect(files.get("ink")).toBe(theirs);
    await own.saveAnyway();
    expect(files.get("ink")).toBe('base = "nord"\n\n[colors]\ntext = "#ffffff"\n');
  });

  it("isn't lost from the list by a look that began before it was made", async () => {
    const looks: (() => void)[] = [];
    const { own, files } = await start((folder) => ({
      lookAtThemes: async () => {
        files.set("other", 'base = "nord"\n');
        const now = await folder.lookAtThemes();
        await new Promise<void>((resolve) => looks.push(resolve));
        return now;
      },
    }));
    const looked = own.look();
    await settle();
    own.askCopy("Make a Copy", own.find("ink")!, () => {});
    await settle();
    const question = own.asked();
    const made = question?.kind === "name" ? question.act("paper") : undefined;
    await settle();
    looks[0]!();
    await Promise.all([looked, made]);
    await settle();
    expect(
      own
        .all()
        .themes.map(({ name }) => name)
        .slice(10),
    ).toEqual(["ink", "other", "paper"]);
  });

  it("tells when something fails, and keeps the changes", async () => {
    const saveTheme = () => Promise.reject(new Error("it can't be written"));
    const { own, failed, set } = await start({ saveTheme });
    await set("text", "#ffffff");
    await own.save();
    await settle();
    expect(failed).toHaveBeenCalledTimes(1);
    expect(own.edited()).toBe("ink");
  });
});
