import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { createPressSwitch, PRESS_SELECTOR, type PressSwitch } from "./press";

const press = (target: Element) =>
  target.dispatchEvent(
    new PointerEvent("pointerdown", {
      bubbles: true,
      cancelable: true,
      composed: true,
      button: 0,
      isPrimary: true,
      pointerType: "mouse",
    }),
  );

describe("PRESS_SELECTOR", () => {
  beforeEach(() => {
    document.body.innerHTML = `
      <a id="link" href="/next">Next</a>
      <a id="anchor">No href</a>
      <button id="button">Save</button>
      <details><summary id="summary">More</summary></details>
      <div id="role-button" role="button" tabindex="0">Row</div>
      <div id="menuitem" role="menuitem">Rename</div>
      <div id="tab" role="tab">Mac</div>
      <span id="opted" data-press>Pick a file</span>
      <span id="off" data-press="off">Off</span>
      <button id="checkbox" role="checkbox" aria-checked="false"></button>
      <button id="radio" role="radio" aria-checked="false"></button>
      <button id="switch" role="switch" aria-checked="false"></button>
      <button id="combobox" role="combobox" aria-expanded="false">Kind</button>
    `;
  });

  const matches = (id: string) => document.getElementById(id)!.matches(PRESS_SELECTOR);

  it("takes links, buttons, summaries, tabs, menu items, button roles and what opts in", () => {
    for (const id of ["link", "button", "summary", "role-button", "menuitem", "tab", "opted"]) expect(matches(id), id).toBe(true);
  });

  it("leaves the form fields native: checkboxes, radios, switches and a select's trigger", () => {
    for (const id of ["checkbox", "radio", "switch", "combobox"]) expect(matches(id), id).toBe(false);
  });

  it("leaves out what opts out, and a link with no address", () => {
    for (const id of ["off", "anchor"]) expect(matches(id), id).toBe(false);
  });
});

describe("createPressSwitch", () => {
  let pressSwitch: PressSwitch;

  beforeEach(() => {
    vi.useFakeTimers();
    document.body.innerHTML = `<button id="save">Save</button>`;
    pressSwitch = createPressSwitch();
  });

  afterEach(() => {
    pressSwitch.set(false);
    vi.useRealTimers();
  });

  const clicksOnSave = () => {
    const onClick = vi.fn();
    document.getElementById("save")!.addEventListener("click", onClick);
    return onClick;
  };

  it("starts off, and acts on press, with the standard selector, once it's set on", () => {
    expect(pressSwitch.on).toBe(false);
    const clicks = clicksOnSave();
    press(document.getElementById("save")!);
    vi.runAllTimers();
    expect(clicks).not.toHaveBeenCalled();

    pressSwitch.set(true);
    expect(pressSwitch.on).toBe(true);
    press(document.getElementById("save")!);
    vi.runAllTimers();
    expect(clicks).toHaveBeenCalledTimes(1);
  });

  it("stops when it's set off, and tells whoever subscribed of each change, once", () => {
    const heard: boolean[] = [];
    const stop = pressSwitch.subscribe((on) => heard.push(on));
    pressSwitch.set(true);
    pressSwitch.set(true);
    pressSwitch.set(false);
    stop();
    pressSwitch.set(true);
    expect(heard).toEqual([true, false]);

    pressSwitch.set(false);
    const clicks = clicksOnSave();
    press(document.getElementById("save")!);
    vi.runAllTimers();
    expect(clicks).not.toHaveBeenCalled();
  });
});
