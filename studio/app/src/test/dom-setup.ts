import { cleanup } from "@solidjs/testing-library";
import { afterEach } from "vitest";

// Each test starts with an empty page: unmount what the last one rendered. (The library does this
// by itself only when Vitest's globals are on, and they aren't here.)
afterEach(() => cleanup());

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
