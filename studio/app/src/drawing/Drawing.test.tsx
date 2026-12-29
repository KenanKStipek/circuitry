import { fireEvent, render, screen } from "@solidjs/testing-library";
import { settle } from "@ui-sdk/core/testing";
import { createSignal } from "solid-js";
import { describe, expect, it, vi } from "vitest";
import type { Outline } from "../core/core";
import { recordedDocuments } from "../core/stand-in-core";
import { tableMeasure } from "../test/table-measure";
import { Drawing } from "./Drawing";
import { EXAMPLE_RUNS } from "./example-runs";
import { layout } from "./layout";
import { isStep, moveAlong, stepInto } from "./moves";
import type { Overlay, StepId } from "./overlay";

const documents = await recordedDocuments();
const outlineOf = (name: string) => documents.find((document) => document.name === name)!.inspection.outline;

async function open(name: string, run?: Overlay) {
  const [selected, setSelected] = createSignal<StepId | null>(null);
  const [overlay, setOverlay] = createSignal<Overlay | undefined>(run);
  const [outline, setOutline] = createSignal<Outline>(outlineOf(name));
  const onEnter = vi.fn<(id: StepId) => void>();
  render(() => (
    <Drawing
      outline={outline()}
      overlay={overlay()}
      selected={selected()}
      onSelect={setSelected}
      onEnter={onEnter}
      label={`The drawing of ${name}`}
      measure={tableMeasure}
    />
  ));
  await settle();
  const press = async (key: string) => {
    fireEvent.keyDown(document.activeElement!, { key });
    await settle();
  };
  const click = async (element: Element) => {
    fireEvent.click(element);
    await settle();
  };
  const update = async (next: Overlay) => {
    setOverlay(next);
    await settle();
  };
  const write = async (name: string) => {
    setOutline(outlineOf(name));
    await settle();
  };
  return { selected, onEnter, press, click, update, write };
}

const step = (name: string | RegExp) => screen.getByRole("button", { name });
const names = () => screen.getAllByRole("button").map((button) => button.getAttribute("aria-label"));

describe("the drawing", () => {
  it("has a button for every step, with a sentence about it", async () => {
    await open("issue");
    expect(screen.getByRole("group", { name: "The drawing of issue" })).toBeTruthy();
    expect(names()).toEqual([
      "goal · yield.",
      "Is this a bug? · triage · if.",
      "answer.",
      "reply · prompt.",
      "fix · up to 5 passes.",
      "patch · prompt.",
      "review · prompt.",
      "Does this review ask for a change? · while.",
      "follow_up · up to 3 plans, 4 steps each.",
      "What comes next? · reflector.",
    ]);
  });

  it("says a line that counts only as it is said aloud", async () => {
    const silent = (time: string): Overlay => ({
      ...EXAMPLE_RUNS.review,
      steps: { "effects[0]": { status: "running", line: `nothing for ${time}`, aloud: "nothing for a while" } },
    });
    await open("issue", silent("30s"));
    const goal = step(/^goal/);
    expect(goal.querySelector(".line")!.textContent).toBe("nothing for 30s");
    expect(goal.getAttribute("aria-label")).toBe("goal · yield. Running, nothing for a while.");
    expect(goal.querySelector("title")!.textContent).not.toContain("30s");
  });

  it("leaves out the seconds of a line that counts before it cuts it", async () => {
    const line = (time: string) => ({ status: "running" as const, line: `nothing for ${time}`, aloud: "nothing for a while" });
    const steps = { "effects[0]": line("45s"), "effects[1].then[0].body[1]": line("12m 10s") };
    await open("issue", { ...EXAMPLE_RUNS.review, steps });
    expect(step(/^goal/).querySelector(".line")!.textContent).toBe("nothing for 45s");
    expect(step(/^review/).querySelector(".line")!.textContent).toBe("nothing for 12m");
  });

  it("has all that is asked in a question's tooltip", async () => {
    await open("issue", EXAMPLE_RUNS.review);
    const tooltip = (name: RegExp) => step(name).querySelector("title")!.textContent;
    expect(tooltip(/^Is this a bug/)).toBe(
      "Is this a bug? {{input.issue}} · triage · if. Done, triage · 5.4s. The answer is yes.",
    );
    expect(tooltip(/^Does this review/)).toBe("{{prime.review.value}} Does this review ask for a change? · while. Not yet.");
    expect(tooltip(/^goal/)).toBe("goal · yield. Done.");
  });

  it("shows an expression without its state., and says all of it", async () => {
    await open("loops");
    const asked = step("size(state.prime.next.value) > 0 · while.");
    expect(asked.querySelector(".title")!.textContent).toBe("size(next.value) > 0");
    expect(asked.querySelector("title")!.textContent).toBe("size(state.prime.next.value) > 0 · while.");
  });

  it("says how each step is in a run, not only in color", async () => {
    await open("issue", EXAMPLE_RUNS.plan);
    expect(names()).toEqual(
      expect.arrayContaining([
        "goal · yield. Done.",
        "Is this a bug? · triage · if. Done, triage · 5.4s. The answer is yes.",
        "reply · prompt. Not taken.",
        "fix · up to 5 passes. Pass 3 of 5. Done.",
        "changelog_entry · prompt. Written by the model. Running, thinking · 1.9s.",
        "issue_reply · prompt. Written by the model. Not yet, checked.",
      ]),
    );
    expect(step(/^changelog_entry/).textContent).toContain("●");
    expect(step(/^patch/).textContent).toContain("✓");
    expect(step(/^reply/).textContent).toContain("not taken");
  });

  it("gives every status a sign and a word", async () => {
    const steps: Overlay["steps"] = {
      "effects[0]": { status: "failed", line: "timed out" },
      "effects[1]": { status: "handled" },
      "effects[2]": { status: "skipped" },
      "effects[3]": { status: "cancelled" },
    };
    await open("chain", { steps, passes: {}, written: {} });
    const said = ["goal", "page", "facts", "one", "answer"].map((name) => step(new RegExp(`^${name}`)).querySelectorAll("text"));
    expect(said.map(([sign, , line]) => [sign!.textContent, line!.textContent])).toEqual([
      ["✗", "timed out"],
      ["✗", "failed, handled"],
      ["·", "skipped"],
      ["■", "cancelled"],
      ["·", "prompt"],
    ]);
  });
});

describe("what a run says", () => {
  it("is cut to fit its box, and whole in the sentence about it", async () => {
    const line = "timed out after 120 seconds, and the server said nothing";
    const steps: Overlay["steps"] = {
      "effects[0]": { status: "failed", line },
      "effects[1]": { status: "done", line, answer: "yes, because it deletes data" },
    };
    await open("issue", { steps, passes: {}, written: {} });
    for (const name of [/^goal/, /^Is this a bug/]) {
      const box = step(name);
      const said = box.querySelector(".line")!.textContent!;
      const width = Number(box.querySelector(".body")!.getAttribute("width"));
      expect(said).toMatch(/^timed out.*…$/);
      expect(tableMeasure(said, "note")).toBeLessThanOrEqual(width - 28);
      expect(box.getAttribute("aria-label")).toContain(line);
    }
    const asked = step(/^Is this a bug/);
    expect(asked.querySelector(".answer-text")!.textContent).toMatch(/^y.*…$/);
    expect(Number(asked.querySelector(".answer")!.getAttribute("width"))).toBeLessThanOrEqual(66);
    expect(asked.getAttribute("aria-label")).toContain("yes, because it deletes data");
  });

  it("is whole when it is as short as usual", async () => {
    await open("issue", EXAMPLE_RUNS.ended);
    expect(step(/^What comes next/).querySelector(".answer-text")!.textContent).toBe("done");
    expect(step(/^patch/).querySelector(".line")!.textContent).toBe("7.6s · 5.1 kt");
  });
});

describe("selecting", () => {
  it("is done with a click, and shown", async () => {
    const { selected, click } = await open("issue");
    await click(step(/^review/).querySelector(".title")!);
    expect(selected()).toBe("effects[1].then[0].body[1]");
    expect(step(/^review/).getAttribute("aria-pressed")).toBe("true");
    expect(document.activeElement).toBe(step(/^review/));
  });

  it("goes along the wires with the arrow keys, into a frame with Enter and out of it with Escape", async () => {
    const { selected, press, click, onEnter } = await open("issue");
    await click(step(/^goal/));
    const way = [
      ["ArrowRight", "effects[1]"],
      ["ArrowRight", "effects[1].else[0]"],
      ["ArrowLeft", "effects[1]"],
      ["ArrowDown", "effects[1].then[0]"],
      ["Enter", "effects[1].then[0].body[0]"],
      ["ArrowRight", "effects[1].then[0].body[1]"],
      ["ArrowRight", "effects[1].then[0].while"],
      ["Escape", "effects[1].then[0]"],
      ["ArrowDown", "effects[1].then[1]"],
      ["ArrowUp", "effects[1].then[0]"],
      ["ArrowUp", "effects[1]"],
    ];
    for (const [key, id] of way) {
      await press(key!);
      expect(selected(), key).toBe(id);
    }
    expect(onEnter).not.toHaveBeenCalled();
    await press("ArrowLeft");
    await press("Enter");
    expect(onEnter).toHaveBeenCalledWith("effects[0]");
  });

  it("has one stop for the Tab key", async () => {
    const { click } = await open("issue");
    const stops = () => screen.getAllByRole("button").filter((button) => button.getAttribute("tabindex") === "0");
    expect(stops()).toEqual([step(/^goal/)]);
    await click(step(/^review/));
    expect(stops()).toEqual([step(/^review/)]);
  });

  it("goes in with a double click", async () => {
    const { onEnter, selected } = await open("issue");
    fireEvent.dblClick(step(/^patch/));
    expect(onEnter).toHaveBeenCalledWith("effects[1].then[0].body[0]");
    fireEvent.dblClick(step(/^follow_up/));
    await settle();
    expect(selected()).toBe("effects[1].then[1].effects[0]");
  });

  it.each(documents.map(({ name }) => name))("reaches every step of %s from the keyboard", (name) => {
    const drawn = layout(outlineOf(name), undefined, 930, { measure: tableMeasure });
    const steps = drawn.boxes.filter(isStep).map(({ id }) => id);
    const reached = new Set(steps.slice(0, 1));
    for (const id of reached) {
      const next = ["ArrowRight", "ArrowDown", "ArrowLeft", "ArrowUp"].map((key) => moveAlong(drawn, id, key));
      for (const to of [...next, stepInto(drawn, id)]) if (to !== undefined) reached.add(to);
    }
    expect(steps.filter((id) => !reached.has(id))).toEqual([]);
  });
});

describe("folding", () => {
  it("is done with the space bar, and undone with Enter", async () => {
    const { press, click, selected } = await open("issue");
    await click(step(/^fix/));
    expect(step(/^fix/).getAttribute("aria-expanded")).toBe("true");
    await press(" ");
    expect(step(/^fix/).getAttribute("aria-label")).toBe("fix · loop · 2 steps.");
    expect(step(/^fix/).getAttribute("aria-expanded")).toBe("false");
    expect(screen.queryByRole("button", { name: /^patch/ })).toBeNull();
    expect(document.activeElement).toBe(step(/^fix/));
    await press("Enter");
    expect(step(/^patch/)).toBeTruthy();
    expect(selected()).toBe("effects[1].then[0]");
  });

  it("is done and undone with a click on the mark before its name", async () => {
    const { click, selected, onEnter } = await open("issue");
    const mark = () => step(/^fix/).querySelector(".drawing-fold path")!;
    await click(mark());
    expect(screen.queryByRole("button", { name: /^patch/ })).toBeNull();
    expect(selected()).toBe("effects[1].then[0]");
    await click(mark());
    expect(step(/^patch/)).toBeTruthy();
    // A double click is two clicks, and no third.
    fireEvent.dblClick(mark());
    await settle();
    expect(step(/^patch/)).toBeTruthy();
    expect(onEnter).not.toHaveBeenCalled();
    expect(step(/^patch/).querySelector(".drawing-fold")).toBeNull();
  });

  it("is done with a double click on a frame's name", async () => {
    await open("issue");
    fireEvent.dblClick(step(/^fix/).querySelector(".drawing-head .title")!);
    await settle();
    expect(screen.queryByRole("button", { name: /^patch/ })).toBeNull();
  });
});

describe("a change", () => {
  /** The elements that a change touches, as the steps (or wires) they belong to. */
  async function touched(change: () => Promise<void>) {
    const seen: MutationRecord[] = [];
    const svg = document.querySelector("svg")!;
    const observer = new MutationObserver((records) => seen.push(...records));
    observer.observe(svg, { subtree: true, childList: true, characterData: true, attributes: true });
    await change();
    seen.push(...observer.takeRecords());
    observer.disconnect();
    const owner = (node: Node) => {
      const element = node instanceof Element ? node : node.parentElement!;
      const owner = element.closest("[data-step], .drawing-wire, .drawing-label, .drawing-ground") ?? element;
      return owner.getAttribute("data-step") ?? owner.getAttribute("class")!.split(" ")[0]!;
    };
    return [...new Set(seen.map(({ target }) => owner(target)))].sort();
  }

  /** The same run a moment later: every object is new, as it is when it comes from the app. */
  const later = (overlay: Overlay, steps: Overlay["steps"] = {}): Overlay => {
    const copy = structuredClone(overlay);
    return { ...copy, steps: { ...copy.steps, ...steps } };
  };

  it("in a run touches only the steps it is about", async () => {
    const { update } = await open("issue", EXAMPLE_RUNS.review);
    expect(await touched(() => update(later(EXAMPLE_RUNS.review)))).toEqual([]);

    const review = "effects[1].then[0].body[1]";
    const writing = { [review]: { status: "running" as const, line: "writing · 5.6s" } };
    expect(await touched(() => update(later(EXAMPLE_RUNS.review, writing)))).toEqual([review]);
    expect(step(/^review/).textContent).toContain("writing · 5.6s");

    const done = { [review]: { status: "done" as const }, "effects[1].then[0].while": { status: "running" as const } };
    // The wire between them too.
    expect(await touched(() => update(later(EXAMPLE_RUNS.review, done)))).toEqual([
      "drawing-wire",
      review,
      "effects[1].then[0].while",
    ]);
  });

  it("in a run of a hundred steps doesn't lay it out again", async () => {
    const measure = vi.fn(tableMeasure);
    const [overlay, setOverlay] = createSignal<Overlay>({ steps: {}, passes: {}, written: {} });
    render(() => (
      <Drawing
        outline={outlineOf("hundred-steps")}
        overlay={overlay()}
        selected={null}
        onSelect={() => {}}
        label=""
        measure={measure}
      />
    ));
    await settle();
    measure.mockClear();
    for (let tick = 0; tick < 50; tick++) {
      const line = `writing · ${tick}s`;
      setOverlay({ steps: { "effects[0]": { status: "running", line } }, passes: {}, written: {} });
      await settle();
    }
    expect(step(/^ask_0/).textContent).toContain("writing · 49s");
    // Only the line that changed is measured.
    expect(measure.mock.calls.filter(([text]) => !text.startsWith("writing"))).toEqual([]);
  });

  it("adds the steps that a model wrote, and keeps the others' elements", async () => {
    const { update } = await open("issue", EXAMPLE_RUNS.review);
    const before = [step(/^goal/), step(/^patch/)];
    await update(EXAMPLE_RUNS.plan);
    expect(step(/^issue_reply/).classList.contains("written")).toBe(true);
    expect([step(/^goal/), step(/^patch/)]).toEqual(before);
    await update(EXAMPLE_RUNS.review);
    expect(screen.queryByRole("button", { name: /^issue_reply/ })).toBeNull();
  });

  it("of the text draws the new document", async () => {
    const { write } = await open("issue");
    await write("one-step");
    expect(names()).toEqual(["hello · prompt."]);
    await write("mistakes");
    expect(step(/^two_ends/)).toBeTruthy();
  });
});
