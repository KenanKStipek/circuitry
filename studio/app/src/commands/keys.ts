import type { Platform } from "../core/core";

/**
 * Keys are written like `mod+k`, `shift+t`, `?` or `escape`. `mod` is Command on macOS and Control
 * elsewhere.
 */
const NAMES: Record<string, string> = { escape: "esc", arrows: "↑↓", enter: "enter", ",": "," };

const parts = (keys: string) => {
  const all = keys.split("+");
  return { mod: all.includes("mod"), shift: all.includes("shift"), key: all.at(-1) ?? "" };
};

/** Whether this key press is `keys`. */
export function matchesKeys(event: KeyboardEvent, keys: string, platform: Platform): boolean {
  const wanted = parts(keys);
  const mod = platform === "macos" ? event.metaKey : event.ctrlKey;
  const other = platform === "macos" ? event.ctrlKey : event.metaKey;
  if (mod !== wanted.mod || other || event.altKey) return false;
  if (event.key.toLowerCase() !== wanted.key) return false;
  // Shift is part of typing a sign like "?", but it changes a letter, and what Enter does.
  return /^([a-z]|enter)$/.test(wanted.key) ? event.shiftKey === wanted.shift : true;
}

/** The press of these keys, as the page would hear it. */
export function pressOfKeys(keys: string, platform: Platform): KeyboardEvent {
  const { mod, shift, key } = parts(keys);
  const isMac = platform === "macos";
  return new KeyboardEvent("keydown", {
    key: key === "enter" ? "Enter" : key,
    metaKey: mod && isMac,
    ctrlKey: mod && !isMac,
    shiftKey: shift,
    bubbles: true,
    cancelable: true,
  });
}

/** The keys as they are shown: `⌘K`, `Ctrl+K`, `T`, `esc`. */
export function showKeys(keys: string, platform: Platform): string {
  const { mod, shift, key } = parts(keys);
  const name = NAMES[key] ?? (mod || shift || isFunctionKey(key) ? key.toUpperCase() : key);
  if (!mod) return name;
  if (platform === "macos") return `${shift ? "⇧" : ""}⌘${name}`;
  return `Ctrl+${shift ? "Shift+" : ""}${name}`;
}

/** The keys for the native menu, which only takes those with a modifier. */
export function accelerator(keys: string | undefined): string | null {
  return keys?.startsWith("mod+") ? `CmdOrCtrl+${keys.slice(4).toUpperCase()}` : null;
}

/** `f8`: no text field has a use for it. */
export const isFunctionKey = (keys: string) => /^f\d+$/.test(keys);

/** Whether a plain key pressed here is typing. */
export function isTyping(target: EventTarget | null): boolean {
  if (!(target instanceof HTMLElement)) return false;
  // An option that has the focus takes no letters.
  return target.isContentEditable || target.matches("input:not([type=radio], [type=checkbox]), textarea, select");
}
