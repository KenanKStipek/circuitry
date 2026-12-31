import { describe, expect, it } from "vitest";
import { accelerator, isTyping, matchesKeys, showKeys } from "./keys";

const press = (key: string, init: KeyboardEventInit = {}) => new KeyboardEvent("keydown", { key, ...init });

describe("keys", () => {
  it("takes Command on macOS and Control elsewhere", () => {
    expect(matchesKeys(press("k", { metaKey: true }), "mod+k", "macos")).toBe(true);
    expect(matchesKeys(press("k", { ctrlKey: true }), "mod+k", "macos")).toBe(false);
    expect(matchesKeys(press("k", { ctrlKey: true }), "mod+k", "linux")).toBe(true);
    expect(matchesKeys(press("k", { metaKey: true }), "mod+k", "windows")).toBe(false);
  });

  it("tells T from t, and takes a sign however it's typed", () => {
    expect(matchesKeys(press("T", { shiftKey: true }), "shift+t", "linux")).toBe(true);
    expect(matchesKeys(press("t"), "shift+t", "linux")).toBe(false);
    expect(matchesKeys(press("?", { shiftKey: true }), "?", "linux")).toBe(true);
    expect(matchesKeys(press("?"), "?", "linux")).toBe(true);
  });

  it("tells Enter from Shift and Enter", () => {
    const shifted = press("Enter", { ctrlKey: true, shiftKey: true });
    expect(matchesKeys(shifted, "mod+enter", "linux")).toBe(false);
    expect(matchesKeys(shifted, "mod+shift+enter", "linux")).toBe(true);
    expect(matchesKeys(press("Enter", { ctrlKey: true }), "mod+shift+enter", "linux")).toBe(false);
    expect(showKeys("mod+shift+enter", "macos")).toBe("⇧⌘enter");
    expect(showKeys("mod+shift+enter", "linux")).toBe("Ctrl+Shift+enter");
    expect(accelerator("mod+shift+enter")).toBe("CmdOrCtrl+SHIFT+ENTER");
  });

  it("leaves a plain key with a modifier to the system", () => {
    expect(matchesKeys(press("0", { metaKey: true }), "0", "macos")).toBe(false);
    expect(matchesKeys(press("0", { altKey: true }), "0", "macos")).toBe(false);
  });

  it("shows them as each system does", () => {
    expect(showKeys("mod+k", "macos")).toBe("⌘K");
    expect(showKeys("mod+k", "windows")).toBe("Ctrl+K");
    expect(showKeys("mod+,", "macos")).toBe("⌘,");
    expect(showKeys("shift+t", "linux")).toBe("T");
    expect(showKeys("escape", "linux")).toBe("esc");
    expect(showKeys("0", "linux")).toBe("0");
  });

  it("gives the native menu only keys with a modifier", () => {
    expect(accelerator("mod+k")).toBe("CmdOrCtrl+K");
    expect(accelerator("shift+t")).toBeNull();
    expect(accelerator(undefined)).toBeNull();
  });

  it("knows a text field", () => {
    expect(isTyping(document.createElement("input"))).toBe(true);
    expect(isTyping(document.createElement("button"))).toBe(false);
    for (const type of ["radio", "checkbox"]) {
      expect(isTyping(Object.assign(document.createElement("input"), { type }))).toBe(false);
    }
  });
});
