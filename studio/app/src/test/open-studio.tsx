import { fireEvent, render, screen } from "@solidjs/testing-library";
import { settle } from "@ui-sdk/core/testing";
import { beforeEach, expect, vi } from "vitest";
import { App } from "../App";
import type { Core, Platform, Theme } from "../core/core";
import recordedThemes from "../core/recorded-themes.json";
import { firstSettings, standInCore } from "../core/stand-in-core";
import { createStudio, StudioContext } from "../studio";

beforeEach(() => {
  window.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} }) as unknown as MediaQueryList;
});

/** The whole app with the stand-in, and `core` in place of some of its answers. */
export async function open(address = "", core: Partial<Core> = {}) {
  let leave = (_runs: string[], _tries: string[]) => {};
  const asked = new URLSearchParams(`platform=linux${address}`);
  const standIn = standInCore(asked);
  const startRun = vi.fn<Core["startRun"]>((...given) => standIn.startRun(...given));
  const all: Core = { ...standIn, startRun, onLeave: async (asked) => void (leave = asked), ...core };
  const themes = { themes: recordedThemes as Theme[], problems: [], folder: "" };
  const systemDark = () => true;
  const studio = createStudio({
    core: all,
    themes,
    settings: firstSettings,
    info: { version: "1", platform: asked.getAll("platform").at(-1) as Platform },
    systemDark,
  });
  render(() => (
    <StudioContext value={studio}>
      <App core={all} />
    </StudioContext>
  ));
  await settle();
  const quit = async (runs: string[], tries: string[] = []) => {
    leave(runs, tries);
    await settle();
  };
  const press = async (name: string | RegExp) => {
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
