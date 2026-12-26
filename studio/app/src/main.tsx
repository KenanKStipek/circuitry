import "@fontsource-variable/geist";
import "@fontsource-variable/geist-mono";
import { render } from "@solidjs/web";
import { createSignal } from "solid-js";
import { App } from "./App";
import type { Core } from "./core/core";
import { createStudio, StudioContext } from "./studio";
import "./styles.css";
import { applyTheme } from "./themes/theme-vars";

/** The app's own core when the page is in the app, and the stand-in in a plain browser. */
async function findCore(): Promise<Core> {
  if ("__TAURI_INTERNALS__" in window) return (await import("./core/tauri-core")).tauriCore;
  return (await import("./core/stand-in-core")).standInCore();
}

const core = await findCore();
const [themes, settings, info] = await Promise.all([core.themes(), core.settings(), core.appInfo()]);

const system = matchMedia("(prefers-color-scheme: dark)");
const [systemDark, setSystemDark] = createSignal(system.matches);
system.addEventListener("change", () => setSystemDark(system.matches));

const studio = createStudio({ core, themes, settings, info, systemDark });
applyTheme(studio.shownTheme());
render(
  () => (
    <StudioContext value={studio}>
      <App core={core} />
    </StudioContext>
  ),
  document.getElementById("app")!,
);
