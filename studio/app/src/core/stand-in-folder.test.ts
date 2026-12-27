import { describe, expect, it } from "vitest";
import { standInCore } from "./stand-in-core";

const core = () => standInCore(new URLSearchParams());

describe("the stand-in's folder", () => {
  it("writes only over what was seen, as the app does", async () => {
    const app = core();
    const { version } = await app.readFile("prompts/tone.md");
    expect(await app.writeFile("prompts/tone.md", "one", version)).toMatchObject({ result: "saved" });
    expect(await app.writeFile("prompts/tone.md", "two", version)).toMatchObject({ result: "changed", now: { text: "one" } });
    expect(await app.writeFile("new.yml", "", version)).toEqual({ result: "changed", now: null });
  });

  it("tells once what changed", async () => {
    const app = core();
    await app.chooseFolder();
    const { version } = await app.readFile("issue.yml");
    expect(await app.look([{ path: "issue.yml", version }])).toEqual({ folder: null, contents_changed: false, changed: [] });
    await app.writeFile("issue.yml", "effects: []", version);
    expect(await app.look([])).toEqual({ folder: null, contents_changed: true, changed: [] });
    expect(await app.look([])).toMatchObject({ contents_changed: false });
    expect(await app.createDocument("mine", "learn/loop")).toBe("mine.yml");
    expect((await app.look([])).folder?.files).toContainEqual({ path: "mine.yml", kind: "document" });
    expect((await app.look([])).folder).toBeNull();
    await expect(app.createDocument("mine.yml", null)).rejects.toThrow("already");
  });
});
