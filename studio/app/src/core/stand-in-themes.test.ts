import { describe, expect, it } from "vitest";
import { OSI_ROLES, STUDIO_ROLES } from "../themes/roles";
import type { DraftTheme, DrawnTheme } from "./core";
import recorded from "./recorded-theme-roles.json";
import { drawLikeOsi, standInThemes } from "./stand-in-themes";

const drafts = recorded.drafts as unknown as [DraftTheme, DrawnTheme][];

describe("the stand-in's themes", () => {
  it.each(drafts)("draws $base with other colors as the core does", (draft, drawn) => {
    expect(drawLikeOsi(draft)).toEqual(drawn);
  });

  it("have every role of osi's, and the list has a name for each", () => {
    const named = [...STUDIO_ROLES, ...OSI_ROLES].map(([role]) => role);
    expect(named.toSorted()).toEqual(Object.keys(recorded.bases.nord).toSorted());
    expect(STUDIO_ROLES.map(([role]) => role).toSorted()).toEqual(Object.keys(drafts[0]![1].colors).toSorted());
  });

  it("tell only of what changed since the last time", async () => {
    const core = standInThemes();
    await core.themes();
    expect(await core.lookAtThemes()).toBeNull();
    await core.createTheme({ name: "ink", base: "nord", colors: {} });
    expect(await core.lookAtThemes()).toBeNull();
    (window as unknown as { studioThemes: Map<string, string> }).studioThemes.set("ink", 'base = "dracula" # mine\n');
    const own = (await core.lookAtThemes())!.themes.at(-1)!.own!;
    expect(own).toMatchObject({ base: "dracula", has_comments: true });
  });
});
