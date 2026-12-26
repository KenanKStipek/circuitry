import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { installPressToActivate } from "./press";

let uninstall: () => void;

beforeEach(() => {
  vi.useFakeTimers();
  document.body.innerHTML = `
    <a id="link" href="#next"><span id="icon">→</span> Next</a>
    <a id="off" href="#off" data-press="off">Off</a>
    <div data-press="off"><a id="inside-off" href="#inside">Inside</a></div>
    <button id="opted" data-press>Opted in</button>
    <button id="disabled" data-press disabled>Disabled</button>
    <button id="plain">Plain</button>
  `;
  uninstall = installPressToActivate();
});

afterEach(() => {
  uninstall();
  vi.useRealTimers();
});

const el = (id: string) => document.getElementById(id)!;

/** A press of the primary mouse button (the pointerdown only: the button is still down). */
const press = (target: Element, init: PointerEventInit = {}) =>
  target.dispatchEvent(
    new PointerEvent("pointerdown", {
      bubbles: true,
      cancelable: true,
      composed: true,
      button: 0,
      isPrimary: true,
      pointerType: "mouse",
      ...init,
    }),
  );

/** Counts the clicks `target` gets. */
const clicksOn = (target: Element) => {
  const onClick = vi.fn();
  target.addEventListener("click", onClick);
  return onClick;
};

describe("installPressToActivate", () => {
  it("clicks a link on the mouse press, before the button comes up", () => {
    const clicks = clicksOn(el("link"));
    press(el("link"));
    expect(clicks).not.toHaveBeenCalled(); // right after the press's own mousedown
    vi.runAllTimers();
    expect(clicks).toHaveBeenCalledTimes(1);
  });

  it("clicks the link when the press lands on something inside it", () => {
    const clicks = clicksOn(el("link"));
    press(el("icon"));
    vi.runAllTimers();
    expect(clicks).toHaveBeenCalledTimes(1);
  });

  it("leaves touch and pen to the browser, so scrolling with a finger on a link doesn't follow it", () => {
    const clicks = clicksOn(el("link"));
    press(el("link"), { pointerType: "touch" });
    press(el("link"), { pointerType: "pen" });
    vi.runAllTimers();
    expect(clicks).not.toHaveBeenCalled();
  });

  it("leaves other buttons and modifier keys alone (new tab, new window, download, menu)", () => {
    const clicks = clicksOn(el("link"));
    for (const init of [{ button: 1 }, { button: 2 }, { ctrlKey: true }, { metaKey: true }, { shiftKey: true }, { altKey: true }])
      press(el("link"), init);
    vi.runAllTimers();
    expect(clicks).not.toHaveBeenCalled();
  });

  it("takes buttons only when they opt in, and never a disabled one", () => {
    const opted = clicksOn(el("opted"));
    const plain = clicksOn(el("plain"));
    const disabled = clicksOn(el("disabled"));
    press(el("opted"));
    press(el("plain"));
    press(el("disabled"));
    vi.runAllTimers();
    expect(opted).toHaveBeenCalledTimes(1);
    expect(plain).not.toHaveBeenCalled();
    expect(disabled).not.toHaveBeenCalled();
  });

  it('waits for the release on anything marked data-press="off", or inside it', () => {
    const off = clicksOn(el("off"));
    const inside = clicksOn(el("inside-off"));
    press(el("off"));
    press(el("inside-off"));
    vi.runAllTimers();
    expect(off).not.toHaveBeenCalled();
    expect(inside).not.toHaveBeenCalled();
  });

  it("lets an element's own pointerdown handler opt out with preventDefault()", () => {
    el("link").addEventListener("pointerdown", (event) => event.preventDefault());
    const clicks = clicksOn(el("link"));
    press(el("link"));
    vi.runAllTimers();
    expect(clicks).not.toHaveBeenCalled();
  });

  it("doesn't click an element that's gone from the page by the time the click is due", () => {
    const link = el("link");
    const clicks = clicksOn(link);
    press(link);
    link.remove();
    vi.runAllTimers();
    expect(clicks).not.toHaveBeenCalled();
  });

  it("stops when it's uninstalled", () => {
    uninstall();
    const clicks = clicksOn(el("link"));
    press(el("link"));
    vi.runAllTimers();
    expect(clicks).not.toHaveBeenCalled();
    uninstall = () => {};
  });
});
