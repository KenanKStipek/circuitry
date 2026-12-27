import { join } from "node:path";
import { describe, expect, it } from "vitest";
import type { Outline, Step } from "../core/core";
import { recordedDocuments } from "../core/stand-in-core";
import { faultsOf } from "../test/drawing-faults";
import { anOutline, aStep, randomOutline, written } from "../test/random-outline";
import { tableMeasure } from "../test/table-measure";
import { EXAMPLE_RUNS } from "./example-runs";
import { layout, type Box, type Layout } from "./layout";
import type { Measure } from "./measure";
import type { Overlay } from "./overlay";

const documents = await recordedDocuments();
const outlineOf = (name: string) => documents.find((document) => document.name === name)!.inspection.outline;
const draw = (
  outline: Outline,
  { overlay, width = 930, folded = {} }: { overlay?: Overlay; width?: number; folded?: Record<string, boolean> } = {},
) => layout(outline, overlay, width, { measure: tableMeasure, folded });
const boxOf = (drawn: Layout, id: string) => drawn.boxes.find((box) => box.id === id)!;
const wiresOf = (drawn: Layout) => drawn.wires.map(({ id }) => id);

/** Every step of a document, whether it is drawn or folded away. */
const allSteps = (steps: Step[]): Step[] => steps.flatMap((step) => [step, ...allSteps(step.steps)]);
const unfolded = (outline: Outline) => Object.fromEntries(allSteps(outline.steps).map((step) => [step.document_path, false]));

/** Steps that are drawn never, or more than once. */
const notOnce = (outline: Outline, { boxes }: Layout) =>
  allSteps(outline.steps)
    .map((step) => step.document_path)
    .filter((path) => boxes.filter((box) => box.id === path).length !== 1);

/** The drawing as lines of text, to see in a review what a change does to it. */
function asText({ boxes, wires, labels, size }: Layout): string {
  const box = (box: Box) => {
    const about = [box.folded && "folded", box.written && "written", box.passes && `passes ${box.passes}`].filter(Boolean);
    const within = box.within === null ? "" : ` in ${box.within}`;
    const words = [box.title, box.note].map((text) => JSON.stringify(text)).join(" ");
    return `${box.shape} ${box.id}${within} at ${box.x},${box.y} ${box.width}x${box.height} ${words} ${about.join(", ")}`.trimEnd();
  };
  return [
    `${size.width}x${size.height}`,
    ...boxes.map(box),
    ...wires.map((wire) => `wire ${wire.id}: ${wire.points.map(({ x, y }) => `${x},${y}`).join(" ")}`),
    ...labels.map((label) => `label ${label.text} of ${label.of} at ${Math.round(label.x)},${Math.round(label.y)}`),
    "",
  ].join("\n");
}

describe("the drawing of every recorded document", () => {
  it("is of the 28 bundled ones, and of those made for its rules", () => {
    expect(documents.filter(({ name }) => name.includes("/"))).toHaveLength(28);
    expect(documents.length).toBeGreaterThan(40);
  });

  it.each(documents.map(({ name }) => name))("%s looks as it did", async (name) => {
    const drawn = asText(draw(outlineOf(name)));
    await expect(drawn).toMatchFileSnapshot(join(import.meta.dirname, "snapshots", `${name.replace("/", "-")}.txt`));
  });

  it.each(Object.entries(EXAMPLE_RUNS))("the run at %s looks as it did", async (moment, overlay) => {
    const drawn = asText(draw(outlineOf("issue"), { overlay }));
    await expect(drawn).toMatchFileSnapshot(join(import.meta.dirname, "snapshots", `run-${moment}.txt`));
  });

  it.each(documents.map(({ name }) => name))("%s has no box on another, and no wire through one, at any width", (name) => {
    const outline = outlineOf(name);
    for (let width = 320; width <= 1600; width += 80) {
      expect(faultsOf(draw(outline, { width })), `${width} wide`).toEqual([]);
      expect(faultsOf(draw(outline, { width, folded: unfolded(outline) })), `${width} wide, unfolded`).toEqual([]);
    }
  });

  it.each(documents.map(({ name }) => name))("%s shows every step once", (name) => {
    const outline = outlineOf(name);
    expect(notOnce(outline, draw(outline, { folded: unfolded(outline) }))).toEqual([]);
  });
});

describe("the drawing of any document", () => {
  it("has no box on another, and no wire through one", { timeout: 30_000 }, () => {
    for (let seed = 0; seed < 500; seed++) {
      const outline = randomOutline(seed);
      const width = 300 + (seed % 14) * 100;
      const folded = seed % 3 ? unfolded(outline) : {};
      expect(faultsOf(draw(outline, { width, folded })), `seed ${seed}, ${width} wide`).toEqual([]);
    }
  });

  it("shows every step once", { timeout: 30_000 }, () => {
    for (let seed = 0; seed < 500; seed++) {
      const outline = randomOutline(seed);
      expect(notOnce(outline, draw(outline, { folded: unfolded(outline) })), `seed ${seed}`).toEqual([]);
    }
  });

  it("has none with the steps that a model wrote either", { timeout: 30_000 }, () => {
    for (let seed = 0; seed < 300; seed++) {
      const outline = randomOutline(seed);
      const reflectors = allSteps(outline.steps).filter((step) => step.kind === "reflector");
      const paths = reflectors.map((step) => step.document_path);
      const overlay: Overlay = {
        steps: {},
        passes: Object.fromEntries(paths.map((path, index) => [path, { now: 1 + (index % 2), of: 3, word: "plan" as const }])),
        written: Object.fromEntries(
          paths.map((path, index) => [
            path,
            Array.from({ length: (seed + index) % 6 }, (_, step) => ({
              id: `${path}/${step}`,
              kind: "prompt",
              name: `step_${"x".repeat(step * 6)}`,
            })),
          ]),
        ),
      };
      const width = 300 + (seed % 14) * 100;
      expect(faultsOf(draw(outline, { overlay, width, folded: unfolded(outline) })), `seed ${seed}`).toEqual([]);
    }
  });

  it("is the same for the same document", () => {
    for (let seed = 0; seed < 40; seed++) expect(draw(randomOutline(seed))).toEqual(draw(randomOutline(seed)));
  });

  it("is as wide as its pane, if that is possible at all", () => {
    for (const { name } of documents) expect(draw(outlineOf(name), { width: 700 }).size.width, name).toBe(700);
  });
});

describe("a chain", () => {
  it("goes across while it fits, and on in the next row", () => {
    const { boxes } = draw(outlineOf("chain"), { width: 700 });
    const rows = [...new Set(boxes.map((box) => box.y))];
    expect(rows).toHaveLength(3);
    expect(rows.map((y) => boxes.filter((box) => box.y === y).length)).toEqual([3, 3, 2]);
  });

  it("goes down from frame to frame", () => {
    const drawn = draw(outlineOf("learn/dynamic"));
    const [first, second] = ["effects[0]", "effects[1]"].map((id) => boxOf(drawn, id));
    expect(second!.y).toBeGreaterThan(first!.y + first!.height);
    expect(second!.width).toBe(first!.width);
  });

  it("of a document without steps is empty", () => expect(draw(anOutline([]))).toMatchObject({ boxes: [], wires: [] }));
});

describe("an if", () => {
  it("goes on below for yes, and to the side for no", () => {
    const drawn = draw(outlineOf("issue"));
    const [asked, yes, no] = ["effects[1]", "effects[1].then[0]", "effects[1].else[0]"].map((id) => boxOf(drawn, id));
    expect(asked).toMatchObject({ shape: "question", title: "Is this a bug?", note: "triage · if" });
    expect(yes!.y).toBeGreaterThan(asked!.y + asked!.height);
    expect(no!.x).toBeGreaterThan(asked!.x + asked!.width);
    expect(drawn.labels.map((label) => label.text)).toEqual(expect.arrayContaining(["yes", "no"]));
  });

  it("without else goes past then for no", () => {
    expect(wiresOf(draw(outlineOf("ifs")))).toEqual(
      expect.arrayContaining([
        "effects[3] yes effects[3].then[0]",
        "effects[3].then[0] next effects[4]",
        "effects[3] no effects[4]",
      ]),
    );
  });

  it("at the end has no way that leads nowhere", () => {
    const drawn = draw(outlineOf("ifs"));
    expect(wiresOf(drawn).filter((id) => id.startsWith("effects[6]"))).toEqual(["effects[6] yes effects[6].then[0]"]);
    expect(drawn.labels.filter((label) => label.of === "effects[6]").map((label) => label.text)).toEqual(["yes"]);
  });

  it("with much in both branches has else below then", () => {
    const drawn = draw(outlineOf("big-branches"));
    const [yes, no] = ["effects[1].then[1]", "effects[1].else[0]"].map((id) => boxOf(drawn, id));
    expect(no!.y).toBeGreaterThan(yes!.y + yes!.height);
    const next = wiresOf(drawn).filter((id) => id.endsWith(" effects[2]"));
    expect(next).toEqual(["effects[1].then[1] next effects[2]", "effects[1].else[2] next effects[2]"]);
  });
});

describe("a loop", () => {
  it("has its limit in its border, its question last, and the way back", () => {
    const drawn = draw(outlineOf("issue"));
    const fix = "effects[1].then[0]";
    expect(boxOf(drawn, fix)).toMatchObject({ shape: "frame", title: "fix", note: "up to 5 passes", passes: 5 });
    expect(boxOf(drawn, `${fix}.while`)).toMatchObject({ title: "Does this review ask for a change?", within: fix });
    expect(wiresOf(drawn)).toContain(`${fix}.while again ${fix}.body[0]`);
  });

  it("is asked before its first pass, unless min_iterations says otherwise", () => {
    const drawn = draw(outlineOf("loops"));
    const [first, last] = ["effects[3]", "effects[2]"];
    expect(
      wiresOf(drawn)
        .filter((id) => id.startsWith(first!))
        .sort(),
    ).toEqual(
      [
        `${first}.while yes ${first}.body[0]`,
        `${first}.body[0] next ${first}.body[1]`,
        `${first}.body[1] yes ${first}.body[1].then[0]`,
        `${first}.body[1] no ${first}.body[1].else[0]`,
        // Back from the end of either branch.
        `${first}.body[1].then[0] again ${first}.while`,
        `${first}.body[1].else[0] again ${first}.while`,
        `${first} next effects[4]`,
      ].sort(),
    );
    expect(boxOf(drawn, `${first}.while`).x).toBeLessThan(boxOf(drawn, `${first}.body[0]`).x);
    expect(drawn.labels.filter(({ of }) => of.startsWith(`${first}.while`)).map(({ text }) => text)).toEqual(["yes"]);
    expect(wiresOf(drawn).filter((id) => id.startsWith(last!))).toEqual([
      `${last}.body[0] next ${last}.body[1]`,
      `${last}.body[1] next ${last}.while`,
      `${last}.while again ${last}.body[0]`,
      `${last} next ${first}`,
    ]);
  });

  it("has its word in a gap of every line that passes there", () => {
    const drawn = draw(outlineOf("loops"), { width: 1100 });
    const back = drawn.wires.filter(({ id }) => id.endsWith(" again effects[3].while"));
    expect(back).toHaveLength(2);
    const word = drawn.labels.find(({ of, kind }) => kind === "again" && back.some(({ id }) => id === of))!;
    for (const { points, path } of back) {
      const passes = Math.max(...points.map(({ x }) => x)) > word.x;
      expect(path.match(/M/g)).toHaveLength(passes ? 2 : 1);
    }
  });

  it("over a list says what it goes over, and asks nothing", () => {
    const drawn = draw(outlineOf("learn/loop"));
    expect(boxOf(drawn, "effects[0]").note).toBe("each language in input.languages, side by side");
    expect(drawn.boxes.some((box) => box.id === "effects[0].while")).toBe(false);
    expect(wiresOf(drawn).filter((id) => id.includes("effects[0]"))).toEqual(["effects[0] next effects[1]"]);
  });
});

describe("a dynamic", () => {
  it("with flow: tree has its steps side by side between two bars", () => {
    const { boxes, wires } = draw(outlineOf("trees"));
    const steps = boxes.filter((box) => box.within === "effects[0]" && box.shape !== "bar" && !box.id.includes("then"));
    expect(new Set(steps.map((box) => box.y)).size).toBe(1);
    for (const { id } of steps) {
      expect(wires.some((wire) => wire.from === "effects[0].start" && wire.to === id)).toBe(true);
      expect(wires.some((wire) => wire.from === id && wire.to === "effects[0].end")).toBe(true);
    }
  });

  it("with more steps than fit beside each other has them below each other, still between two bars", () => {
    const { boxes } = draw(outlineOf("trees"));
    const steps = boxes.filter((box) => box.within === "effects[1]" && box.shape !== "bar");
    expect(new Set(steps.map((box) => box.x)).size).toBe(1);
    const [start, end] = ["start", "end"].map((name) => boxes.find((box) => box.id === `effects[1].${name}`)!);
    expect(start!.height).toBeGreaterThan(400);
    expect(end!.x).toBeGreaterThan(start!.x + 200);
  });
});

describe("finally", () => {
  it("is below a line, and reached from there whatever happens above", () => {
    const drawn = draw(outlineOf("finally"));
    for (const [frame, first, last] of [
      ["", "finally[0]", "effects[1]"],
      ["effects[1]", "effects[1].finally[0]", "effects[1].effects[1]"],
    ]) {
      const line = boxOf(drawn, `${frame}.finally`);
      const above = boxOf(drawn, last!);
      expect(line.shape).toBe("line");
      expect(line.y).toBeGreaterThan(above.y + above.height);
      expect(wiresOf(drawn).filter((id) => id.endsWith(` ${first}`))).toEqual([`${frame}.finally next ${first}`]);
    }
  });
});

describe("a reflector", () => {
  const plan = "effects[1].then[1]";

  it("has a place for the steps that the model will write", () => {
    const drawn = draw(outlineOf("issue"));
    expect(boxOf(drawn, plan).note).toBe("up to 3 plans, 4 steps each");
    expect(boxOf(drawn, `${plan}.effects[0]`)).toMatchObject({ shape: "question", title: "What comes next?" });
    expect(boxOf(drawn, `${plan}.place`)).toMatchObject({ shape: "place", title: "the model writes these steps" });
  });

  it("has the steps that it wrote in that place, and nothing else moves", () => {
    const before = draw(outlineOf("issue"), { overlay: EXAMPLE_RUNS.review });
    const after = draw(outlineOf("issue"), { overlay: EXAMPLE_RUNS.plan });
    const isNew = (box: Box) => box.id.startsWith(`${plan}/`) || box.shape === "place";
    expect(after.boxes.filter(isNew).map((box) => [box.title, box.written])).toEqual([
      ["changelog_entry", true],
      ["issue_reply", true],
      ["release_note", true],
    ]);
    expect(after.boxes.filter((box) => !isNew(box))).toEqual(before.boxes.filter((box) => !isNew(box)));
  });

  it("asks after its last step if that isn't a prompt, and shows the steps in it", () => {
    const inside = aStep("prompt", "effects[0].effects[0].body[0]", { branch: "body", name: written("look") });
    const loop = aStep("loop", "effects[0].effects[0]", { steps: [inside] });
    const drawn = draw(anOutline([aStep("reflector", "effects[0]", { steps: [loop] })]));
    expect(boxOf(drawn, inside.document_path)).toMatchObject({ title: "look", within: loop.document_path });
    expect(wiresOf(drawn)).toContain(`${loop.document_path} next effects[0].plan`);
    expect(boxOf(drawn, "effects[0].plan").title).toBe("What comes next?");
  });

  it("goes back to its question for the next plan", () => {
    const back = `${plan}/release_note again ${plan}.effects[0]`;
    expect(wiresOf(draw(outlineOf("issue"), { overlay: EXAMPLE_RUNS.plan }))).not.toContain(back);
    expect(wiresOf(draw(outlineOf("issue"), { overlay: EXAMPLE_RUNS.ended }))).toContain(back);
  });
});

describe("a use", () => {
  const uses = { by: "path" as const, document: written("./docs/brief.yml") };

  it("is one step that names its document", () => {
    const drawn = draw(anOutline([aStep("use", "effects[0]", { name: written("brief"), uses })]));
    expect(drawn.boxes).toMatchObject([{ shape: "step", title: "brief", note: "use · brief.yml" }]);
  });

  it("is a frame around the document's steps when they are known", () => {
    const steps = [aStep("prompt", "effects[0]/effects[0]"), aStep("prompt", "effects[0]/effects[1]")];
    const drawn = draw(anOutline([aStep("use", "effects[0]", { uses, steps })]));
    expect(drawn.boxes.map((box) => [box.shape, box.within])).toEqual([
      ["frame", null],
      ["step", "effects[0]"],
      ["step", "effects[0]"],
    ]);
  });

  it("has the steps of a document with flow: tree side by side between two bars", () => {
    const [one, two] = ["effects[0].use.effects[0]", "effects[0].use.effects[1]"];
    const steps = [aStep("prompt", one!), aStep("prompt", two!)];
    const drawn = draw(anOutline([aStep("use", "effects[0]", { uses, flow: "tree", steps })]));
    expect(boxOf(drawn, one!).y).toBe(boxOf(drawn, two!).y);
    expect(wiresOf(drawn)).toEqual([
      `effects[0].start next ${one}`,
      `${one} next effects[0].end`,
      `effects[0].start next ${two}`,
      `${two} next effects[0].end`,
    ]);
  });

  it("has them below each other where they don't fit, also around another tree", () => {
    const inside = Array.from({ length: 4 }, (_, index) => aStep("prompt", `effects[0].effects[0].use.effects[${index}]`));
    const used = aStep("use", "effects[0].effects[0]", { uses, flow: "tree", steps: inside });
    const beside = aStep("prompt", "effects[0].effects[1]");
    const drawn = draw(anOutline([aStep("dynamic", "effects[0]", { flow: "tree", steps: [used, beside] })]), { width: 700 });
    expect(new Set(inside.map((step) => boxOf(drawn, step.document_path).x)).size).toBe(1);
    expect(faultsOf(drawn)).toEqual([]);
    expect(drawn.size.width).toBe(700);
  });
});

describe("long names", () => {
  it("are cut to fit their box, and are whole in `full`", () => {
    for (const box of draw(outlineOf("long-names")).boxes) {
      if (box.shape === "step") expect(tableMeasure(box.title, "title")).toBeLessThan(box.width - 28);
      if (!box.title.includes("…")) continue;
      expect(box.full).not.toContain("…");
      // An expression is there as it is written, with its `state.`.
      expect(box.full).toContain(box.title.split("…")[0]!);
    }
  });

  it("of eighty characters are cut, and short ones aren't", () => {
    const [long, short] = [draw(outlineOf("long-names")), draw(outlineOf("one-step"))].map((drawn) => drawn.boxes[0]!);
    expect(long!.title).toMatch(/^a_name_of_eighty.*…$/);
    expect(short).toMatchObject({ title: "hello" });
    expect(short!.full).toBeUndefined();
  });

  it("keep both ends when they are expressions", () => {
    const { boxes } = draw(outlineOf("agents/agent_loop"));
    const questions = boxes.filter((box) => box.shape === "question" && box.title.includes("…")).map((box) => box.title);
    expect(questions).toEqual(expect.arrayContaining([expect.stringMatching(/^decide\..*'git_status'$/)]));
  });
});

describe("folding", () => {
  it("starts below three levels of frames, with the number of steps inside", () => {
    const { boxes } = draw(outlineOf("ten-levels"));
    const folded = boxes.filter((box) => box.folded);
    expect(folded).toMatchObject([{ shape: "step", title: "level_5", note: "loop · 6 steps" }]);
  });

  it("is up to the person after that", () => {
    const outline = outlineOf("ten-levels");
    const deep = boxOf(draw(outline), "effects[0]");
    expect(deep.folded).toBeUndefined();
    expect(draw(outline, { folded: { "effects[0]": true } }).boxes).toMatchObject([{ folded: true, note: "dynamic · 12 steps" }]);
    const all = draw(outline, { folded: unfolded(outline) }).boxes;
    expect(all.some((box) => box.title === "bottom")).toBe(true);
    expect(all.some((box) => box.folded)).toBe(false);
  });
});

describe("the work it takes", () => {
  /** How often a text is measured: the same on a busy machine. */
  const work = (outline: Outline) => {
    let measured = 0;
    const measure: Measure = (text, style) => (measured++, tableMeasure(text, style));
    layout(outline, undefined, 1500, { measure, folded: unfolded(outline) });
    return measured;
  };

  it("grows with the number of steps", () => expect(work(outlineOf("hundred-steps"))).toBeLessThan(100 * 40));

  it("doesn't double with every else in an else, or every tree in a tree", () => {
    const condition = { field: "if", mode: "cel", text: written("state.x"), span: written("").span };
    const ladder = (left: number, path: string): Step => {
      const steps = [aStep("prompt", `${path}.then[0]`, { branch: "then" })];
      if (left) steps.push({ ...ladder(left - 1, `${path}.else[0]`), branch: "else" });
      return aStep("if", path, { condition, steps });
    };
    const trees = (left: number, path: string): Step => {
      const steps = [aStep("prompt", `${path}.effects[0]`)];
      if (left) steps.push(trees(left - 1, `${path}.effects[1]`));
      return aStep("dynamic", path, { flow: "tree", steps });
    };
    expect(work(anOutline([ladder(30, "effects[0]")]))).toBeLessThan(1500);
    expect(work(anOutline([trees(10, "effects[0]")]))).toBeLessThan(1500);
  });
});
