import { cleanup } from "@solidjs/testing-library";
import { afterAll, afterEach } from "vitest";

// Each test starts with an empty page: unmount what the last one rendered. (The library does this
// by itself only when Vitest's globals are on, and they aren't here.)
afterEach(() => cleanup());

// The app's clock goes as long as its window is there, and so does a run of the stand-in. A test file's
// window is taken away at its end, and what comes after that would find no `document`.
const timers = new Set<ReturnType<typeof setTimeout>>();
const { setTimeout: startTimeout, setInterval: startInterval } = globalThis;
const kept = <T extends ReturnType<typeof setTimeout>>(timer: T) => {
  timers.add(timer);
  return timer;
};
globalThis.setTimeout = ((...given: Parameters<typeof setTimeout>) => kept(startTimeout(...given))) as typeof setTimeout;
globalThis.setInterval = ((...given: Parameters<typeof setInterval>) => kept(startInterval(...given))) as typeof setInterval;
afterAll(() => timers.forEach((timer) => clearTimeout(timer)));

// UI SDK's development warnings fail the test that caused them.
declare global {
  var __UI_SDK_STRICT__: boolean | undefined;
}
globalThis.__UI_SDK_STRICT__ = true;

// What jsdom lacks that UI SDK's popups and the editor use. Assigned, not
// `??=`: jsdom has some of these without the parts that matter.
HTMLElement.prototype.showPopover = function () {};
HTMLElement.prototype.hidePopover = function () {};
Element.prototype.getAnimations = () => [];
Element.prototype.scrollIntoView = function () {};
Element.prototype.checkVisibility = () => true;
Element.prototype.getClientRects = () => [] as unknown as DOMRectList;
Range.prototype.getClientRects = () => [] as unknown as DOMRectList;
document.elementFromPoint = () => null;
document.elementsFromPoint = () => [];
globalThis.ResizeObserver ??= class {
  observe() {}
  unobserve() {}
  disconnect() {}
};
document.head.append(Object.assign(document.createElement("style"), { textContent: "[popover] { display: block !important }" }));
