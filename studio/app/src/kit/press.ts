/**
 * Press-to-activate: buttons and links act when the mouse button goes *down*, not when it comes up.
 *
 * On a qualifying press it dispatches a normal click on the element, so click handlers keep
 * working, and it swallows the browser's own click that follows the release, so nothing fires
 * twice.
 *
 * The click comes right after the press's own mousedown, so everything a normal click does first
 * still happens first: the focus moves to the element (a field being left fires its change event),
 * and whatever the click then focuses, such as a dialog it opens, keeps the focus, with no focus
 * ring. The browser still counts it as the user's gesture.
 *
 * Left alone: touch and pen (a finger that starts scrolling on a button must not press it), the
 * other mouse buttons, presses with a modifier key, and the keyboard.
 *
 * Opt out per element or subtree with data-press="off", or by calling preventDefault() in an
 * element's own pointerdown handler. Opt other elements in with data-press.
 */

export type PressToActivateOptions = {
  /** Elements that activate on press. Default: links with an href, plus anything with [data-press]. */
  selector?: string;
  /** Pointer types that activate on press. Default: mouse only. */
  pointerTypes?: readonly string[];
  /** Where to listen. Default: document. */
  root?: Document | HTMLElement;
};

export function installPressToActivate(options: PressToActivateOptions = {}): () => void {
  const selector = options.selector ?? 'a[href], [data-press]:not([data-press="off"])';
  const pointerTypes = new Set(options.pointerTypes ?? ["mouse"]);
  const root = options.root ?? document;

  let dispatching = false; // our own synthetic click is in flight
  let swallowNextClick = false; // the browser's click after this press must not fire
  let releaseTimer: ReturnType<typeof setTimeout> | undefined;

  const onPointerDown = (event: Event) => {
    const press = event as PointerEvent;
    swallowNextClick = false;
    if (press.defaultPrevented || !press.isPrimary || press.button !== 0) return;
    if (!pointerTypes.has(press.pointerType)) return;
    if (press.metaKey || press.ctrlKey || press.shiftKey || press.altKey) return;

    const origin = press.composedPath()[0];
    if (!(origin instanceof Element)) return;
    const target = origin.closest<HTMLElement>(selector);
    if (!target || target.closest('[data-press="off"]')) return;
    if (target.matches(':disabled, [aria-disabled="true"]') || target.isContentEditable) return;

    swallowNextClick = true;
    clearTimeout(releaseTimer);
    // After this press's mousedown and what it does (it's in the same task): see the top of the file.
    setTimeout(() => {
      if (!target.isConnected || target.matches(":disabled")) return;
      dispatching = true;
      try {
        target.click();
      } finally {
        dispatching = false;
      }
    }, 0);
  };

  const onClick = (event: Event) => {
    if (dispatching || !swallowNextClick || !event.isTrusted) return;
    // A click from the keyboard (Enter, Space) is never the release of a press. This matters
    // when a press loses its release, e.g. to the file picker or a dialog it opened.
    if ((event as MouseEvent).detail === 0) return;
    swallowNextClick = false;
    event.preventDefault();
    event.stopImmediatePropagation();
  };

  // The browser dispatches its click (if any) in the same task as pointerup,
  // so stop swallowing right after that task: later clicks are untouched.
  const onPointerEnd = () => {
    if (!swallowNextClick) return;
    clearTimeout(releaseTimer);
    releaseTimer = setTimeout(() => {
      swallowNextClick = false;
    }, 0);
  };

  root.addEventListener("pointerdown", onPointerDown); // bubble: element handlers can opt out first
  root.addEventListener("click", onClick, true); // capture: runs before routers and app handlers
  root.addEventListener("pointerup", onPointerEnd, true);
  root.addEventListener("pointercancel", onPointerEnd, true);

  return () => {
    clearTimeout(releaseTimer);
    root.removeEventListener("pointerdown", onPointerDown);
    root.removeEventListener("click", onClick, true);
    root.removeEventListener("pointerup", onPointerEnd, true);
    root.removeEventListener("pointercancel", onPointerEnd, true);
  };
}

/**
 * What acts on press. Form fields are buttons underneath (a checkbox, a radio, a switch, a
 * select's trigger) and keep a form field's timing: they change when the mouse button comes up.
 */
export const PRESS_SELECTOR = [
  "a[href]",
  'button:not([role="checkbox"], [role="radio"], [role="switch"], [role="combobox"])',
  "summary",
  '[role="button"]',
  '[role="menuitem"]',
  '[role="tab"]',
  '[data-press]:not([data-press="off"])',
].join(", ");

export type PressSwitch = {
  /** Whether presses act on mouse down on this page now. */
  readonly on: boolean;
  /** Switches it on or off on this page. */
  set(on: boolean): void;
  /** Calls `listener` with each change; returns the function that stops it. */
  subscribe(listener: (on: boolean) => void): () => void;
};

/** Press-to-activate, switched on and off by the setting for people who need to be able to cancel a press. It starts off. */
export function createPressSwitch(options: Omit<PressToActivateOptions, "selector"> & { selector?: string } = {}): PressSwitch {
  let uninstall: (() => void) | undefined;
  const listeners = new Set<(on: boolean) => void>();
  return {
    get on() {
      return uninstall !== undefined;
    },
    set(on) {
      if (on === (uninstall !== undefined)) return;
      if (on) uninstall = installPressToActivate({ ...options, selector: options.selector ?? PRESS_SELECTOR });
      else {
        uninstall?.();
        uninstall = undefined;
      }
      for (const listener of listeners) listener(on);
    },
    subscribe(listener) {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
  };
}
