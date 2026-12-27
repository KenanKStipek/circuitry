import { expect, it } from "vitest";
import type { ValueRow } from "../core/core";
import { groupsAround, keyOf, unfolded } from "./folding";

const row = (name: string, depth: number, is_group = false): ValueRow => ({
  id: name,
  depth,
  name,
  sign: is_group ? "group" : "stored",
  written: null,
  size: null,
  short: "",
  is_group,
});
const rows = [row("goal", 0), row("fix", 0, true), row("one", 1, true), row("patch", 2), row("two", 1), row("end", 0)];
const names = (rows: ValueRow[]) => rows.map(({ name }) => name).join(" ");

it("hides what is in a folded group, however deep, and nothing after it", () => {
  expect(names(unfolded(rows, new Set()))).toBe("goal fix one patch two end");
  expect(names(unfolded(rows, new Set(["one"])))).toBe("goal fix one two end");
  expect(names(unfolded(rows, new Set(["fix"])))).toBe("goal fix end");
  // One in it that was folded before stays so when the outer one is opened again.
  expect(names(unfolded(rows, new Set(["fix", "one"])))).toBe("goal fix end");
});

it("knows the groups around a row, and has a name for a heading", () => {
  expect(names(groupsAround(rows, "patch"))).toBe("one fix");
  expect(names(groupsAround(rows, "end"))).toBe("");
  expect(names(groupsAround(rows, "gone"))).toBe("");
  expect(keyOf({ ...row("Files", 0), id: null })).toBe("heading Files");
});
