import { cleanup } from "@solidjs/testing-library";
import { afterAll, afterEach } from "vitest";

// Each test starts with an empty page: unmount what the last one rendered. (The library does this
// by itself only when Vitest's globals are on, and they aren't here.)
afterEach(() => cleanup());

// The app's clock goes as long as its window is there. A test file's window is taken away at its end,
// and an interval that still goes then would find no `document`.
const intervals = new Set<ReturnType<typeof setInterval>>();
const startInterval = globalThis.setInterval;
globalThis.setInterval = ((...given: Parameters<typeof setInterval>) => {
  const interval = startInterval(...given);
  intervals.add(interval);
  return interval;
}) as typeof setInterval;
afterAll(() => intervals.forEach((interval) => clearInterval(interval)));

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
