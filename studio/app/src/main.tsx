import "@fontsource-variable/geist";
import "@fontsource-variable/geist-mono";
import { render } from "@solidjs/web";
import { createSignal } from "solid-js";
import { App, type AppProps } from "./App";
import type { Core } from "./core/core";
import { createStudio, StudioContext } from "./studio";
import "./styles.css";
import { applyTheme } from "./themes/theme-vars";

const inApp = "__TAURI_INTERNALS__" in window;

/** The app's own core when the page is in the app, and the stand-in in a plain browser. */
async function findCore(): Promise<Core> {
  if (inApp) return (await import("./core/tauri-core")).tauriCore;
  return (await import("./core/stand-in-core")).standInCore();
}

const core = await findCore();
const [themes, settings, info] = await Promise.all([core.themes(), core.settings(), core.appInfo()]);

const system = matchMedia("(prefers-color-scheme: dark)");
const [systemDark, setSystemDark] = createSignal(system.matches);
system.addEventListener("change", () => setSystemDark(system.matches));

const studio = createStudio({ core, themes, settings, info, systemDark });
applyTheme(studio.shownTheme());

const address = new URLSearchParams(location.search);
let write: AppProps["write"];
if (!inApp && address.has("drawing")) {
  write = await (await import("./drawing/DrawingPage")).drawingPage(address);
  studio.show("write");
}

if (!inApp && address.has("form")) {
  write = await (await import("./questions/FormPage")).formPage(address);
  studio.show("write");
}

render(
  () => (
    <StudioContext value={studio}>
      <App core={core} write={write} />
    </StudioContext>
  ),
  document.getElementById("app")!,
);
