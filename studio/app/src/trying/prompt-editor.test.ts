import { Text } from "@codemirror/state";
import { afterEach, describe, expect, it, vi } from "vitest";
import { differenceOf, promptEditor, undoIn } from "./prompt-editor";

const textOf = (text: string) => Text.of(text.split("\n"));
const difference = (then: string, now: string) => {
  const { removed, added } = differenceOf(textOf(then), textOf(now));
  return { removed: removed.map(({ text, number }) => `${number} ${text}`), added };
};

describe("the difference from the prompt as it ran", () => {
  it("is told line by line", () => {
    expect(difference("a\nb\nc", "a\nb\nc")).toEqual({ removed: [], added: [] });
    expect(difference("a\nb\nc", "a\nB!\nc")).toEqual({ removed: ["2 b"], added: [2] });
    expect(difference("a\nb", "a\nb\nc\nd")).toMatchObject({ added: expect.arrayContaining([3, 4]) });
    expect(difference("a\nb\nc", "a\nc")).toEqual({ removed: ["2 b"], added: [] });
    expect(difference("a\nb", "")).toMatchObject({ removed: ["1 a", "2 b"] });
  });

  it("has each line that is gone where it was", () => {
    const [removed] = differenceOf(textOf("a\nb\nc"), textOf("a\nx\nc")).removed;
    expect(removed!.before).toBe(2);
  });
});

describe("the editor of a prompt", () => {
  afterEach(() => document.body.replaceChildren());
  const AS_IT_RAN = "Ask for one change.\n{{prime.patch.value}}";
  const open = (text = AS_IT_RAN) => {
    const place = document.body.appendChild(document.createElement("div"));
    const [onText, onUndo, onLeave] = [vi.fn<(text: string) => void>(), vi.fn<(can: boolean) => void>(), vi.fn<() => void>()];
    const view = promptEditor(place, { text, asItRan: AS_IT_RAN, first: 33, onText, onUndo, onLeave });
    return { view, place, onText, onUndo, onLeave };
  };

  it("shows the old line above the new one, with the numbers that they have in the file", () => {
    const { view, place, onText, onUndo } = open();
    expect(place.querySelector(".prompt-removed, .prompt-added")).toBeNull();
    view.dispatch({ changes: { from: 0, to: 3, insert: "Beg" } });
    expect(place.querySelector(".prompt-removed")!.textContent).toBe("Ask for one change.");
    expect(place.querySelector(".cm-line.prompt-added")!.textContent).toBe("Beg for one change.");
    expect(onText).toHaveBeenLastCalledWith("Beg for one change.\n{{prime.patch.value}}");
    expect(onUndo).toHaveBeenLastCalledWith(true);
    undoIn(view);
    expect(place.querySelector(".prompt-removed, .prompt-added")).toBeNull();
    expect(onUndo).toHaveBeenLastCalledWith(false);
  });

  it("goes back to the prompt as it ran, also in a new editor", () => {
    const { view, onText, onUndo } = open("Ask for nothing.");
    expect(view.state.doc.toString()).toBe("Ask for nothing.");
    expect(onUndo).toHaveBeenLastCalledWith(true);
    // What is written now is a step of its own.
    view.dispatch({ changes: { from: 0, to: 3, insert: "Beg" }, userEvent: "input.type" });
    undoIn(view);
    expect(view.state.doc.toString()).toBe("Ask for nothing.");
    undoIn(view);
    expect(onText).toHaveBeenLastCalledWith(AS_IT_RAN);
    expect(onUndo).toHaveBeenLastCalledWith(false);
  });

  it("leaves Control and Enter to the screen, and Escape leads out of it", () => {
    const { view, onLeave, onText } = open();
    const press = (key: string, init: KeyboardEventInit = {}) => {
      const event = new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true, ...init });
      view.contentDOM.dispatchEvent(event);
      return event;
    };
    press("Enter", { ctrlKey: true });
    expect(onText).not.toHaveBeenCalled();
    // The view's own Escape would leave it at the same press.
    expect(press("Escape").defaultPrevented).toBe(true);
    expect(onLeave).toHaveBeenCalledTimes(1);
  });
});
