import { cleanup, fireEvent, render, screen } from "@solidjs/testing-library";
import { settle } from "@ui-sdk/core/testing";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { App } from "../App";
import type { BeforeRun, Core, Theme } from "../core/core";
import recordedThemes from "../core/recorded-themes.json";
import { firstSettings, standInCore } from "../core/stand-in-core";
import { createStudio, StudioContext } from "../studio";

beforeEach(() => {
  window.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} }) as unknown as MediaQueryList;
});
afterEach(cleanup);

async function open(address = "", core: Partial<Core> = {}) {
  let leave = (_runs: string[]) => {};
  const standIn = standInCore(new URLSearchParams(`platform=linux${address}`));
  const startRun = vi.fn<Core["startRun"]>((...given) => standIn.startRun(...given));
  const all: Core = { ...standIn, startRun, onLeave: async (asked) => void (leave = asked), ...core };
  const themes = { themes: recordedThemes as Theme[], problems: [], folder: "" };
  const systemDark = () => true;
  const studio = createStudio({
    core: all,
    themes,
    settings: firstSettings,
    info: { version: "1", platform: "linux" },
    systemDark,
  });
  render(() => (
    <StudioContext value={studio}>
      <App core={all} />
    </StudioContext>
  ));
  await settle();
  const quit = async (runs: string[]) => {
    leave(runs);
    await settle();
  };
  const press = async (name: string) => {
    fireEvent.click(screen.getByRole("button", { name }));
    await settle();
  };
  const key = async (key: string, init: KeyboardEventInit = {}) => {
    fireEvent.keyDown(document.activeElement ?? document.body, { key, ...init });
    await settle();
  };
  const openFolder = async () => {
    await key("o", { ctrlKey: true });
    // It takes more turns than one.
    await vi.waitFor(() => expect(studio.writing.documentPath()).toBe("issue.yml"));
  };
  return { studio, startRun, quit, press, key, openFolder };
}

const before = (more: Partial<BeforeRun>): BeforeRun => ({
  needs: [],
  asks: false,
  unsupported: [],
  inputs: [],
  last: {},
  ...more,
});

it("says what a document needs, and runs it once that is allowed", async () => {
  const needs = [{ word: "shell", about: "runs programs on this computer", by: ["tests · shell"] }];
  const { startRun, press, key, studio, openFolder } = await open("", { beforeRun: async () => before({ needs, asks: true }) });
  await openFolder();
  await key("Enter", { ctrlKey: true });
  expect((await screen.findByRole("dialog")).textContent).toContain("runs programs on this computer · tests · shell");
  expect(startRun).not.toHaveBeenCalled();
  await press("Cancel");
  expect(startRun).not.toHaveBeenCalled();
  await key("Enter", { ctrlKey: true });
  await press("Allow and Run");
  expect(startRun).toHaveBeenCalledWith("issue.yml", [], { label: null, engine: null, allow: true });
  await vi.waitFor(() => expect(studio.screen()).toBe("flow"));
});

it("asks for the inputs, with those of the last time, and not without one that is needed", async () => {
  const span = { start: { line: 0, column: 0, offset: 0 }, end: { line: 0, column: 0, offset: 0 } };
  const input = { declared: true, type: "string", default: null, description: null, document_path: "", span };
  const inputs = [
    { ...input, name: "issue", required: true },
    { ...input, name: "tone", required: false, default: '"kind"' },
  ];
  const { startRun, press, openFolder } = await open("", {
    beforeRun: async () => before({ inputs, last: { issue: "a bug" } }),
  });
  await openFolder();
  await press("▶ Run");
  const issue = await screen.findByRole<HTMLTextAreaElement>("textbox", { name: "issue string" });
  expect(issue.value).toBe("a bug");
  expect(screen.getByRole<HTMLTextAreaElement>("textbox", { name: "tone string, optional" }).value).toBe("kind");
  fireEvent.input(issue, { target: { value: "" } });
  await press("Run");
  expect(screen.getByText("issue is needed.")).toBeTruthy();
  expect(startRun).not.toHaveBeenCalled();
  fireEvent.input(issue, { target: { value: "another" } });
  await press("Run");
  const given = [
    { name: "issue", value: "another" },
    { name: "tone", value: "kind" },
  ];
  expect(startRun).toHaveBeenCalledWith("issue.yml", given, { label: null, engine: null, allow: true });
});

it("offers cof for what electricity can't run", async () => {
  const { startRun, press, openFolder } = await open("&unsupported=yes", {
    beforeRun: async () => before({ unsupported: ["The tool `git` isn't in electricity yet"] }),
  });
  await openFolder();
  await press("▶ Run");
  expect((await screen.findByRole("dialog")).textContent).toContain("The tool `git` isn't in electricity yet");
  await press("Run with cof");
  expect(startRun.mock.calls[0]?.[2]).toEqual({ label: null, engine: "cof", allow: true });
});

it("asks about the runs that go before it quits", async () => {
  const [leave, stopRun] = [vi.fn(async () => {}), vi.fn(async () => {})];
  const { quit, press } = await open("", { leave, stopRun });
  await quit(["one", "two"]);
  expect(leave).not.toHaveBeenCalled();
  await press("Stop Them");
  expect(stopRun.mock.calls).toEqual([["one"], ["two"]]);
  expect(leave).toHaveBeenCalledTimes(1);

  await quit(["one"]);
  await press("Cancel");
  expect(leave).toHaveBeenCalledTimes(1);
  await quit(["one"]);
  await press("Leave It Running");
  expect(stopRun).toHaveBeenCalledTimes(2);
  expect(leave).toHaveBeenCalledTimes(2);
  // Closing the window leaves them going, and doesn't ask.
  await quit([]);
  expect(leave).toHaveBeenCalledTimes(3);
});

it("lists the runs, selects one with the arrow keys and dismisses it", async () => {
  const { key, studio } = await open();
  const selected = () => screen.getByRole("option", { selected: true }).textContent;
  screen.getByRole("listbox", { name: "Runs" }).focus();
  expect(selected()).toContain("sandy-coyote");
  await key("ArrowDown");
  expect(selected()).toContain("Two chapters");
  await key("x");
  expect(screen.queryByText("Two chapters")).toBeNull();
  expect(selected()).toContain("round-marble");
  await key("Enter");
  await vi.waitFor(() => expect(studio.screen()).toBe("flow"));
  expect(screen.getByRole("heading", { level: 1 }).textContent).toBe("wait.yml");
});
