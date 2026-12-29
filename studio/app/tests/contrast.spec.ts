import { colorDistance, parseColor } from "@ui-sdk/core/color";
import { expect, test, type Page } from "@playwright/test";
import type { Colors } from "../src/core/core";
import { PAIRS, paintColor } from "../src/themes/contrast";
import { FILLS, textOn } from "../src/themes/theme-vars";

declare global {
  interface Window {
    /** The stand-in's theme files: a test changes them as an editor would. */
    studioThemes: Map<string, string>;
  }
}

/** Colors that no two of are alike, nor any mixes of them: what the page shows tells which roles it's of. */
const MARKS: Colors = {
  background: "#101018",
  bg_inset: "#3a1010",
  bg_surface: "#103a10",
  selection_bg: "#10104a",
  selection_fg: "#ffd0ff",
  text: "#ffffff",
  fg_muted: "#a0ffff",
  dim: "#808000",
  border: "#ff80c0",
  border_focused: "#00ff80",
  accent_primary: "#ff8000",
  accent_secondary: "#c000ff",
  status_done: "#00c000",
  status_info: "#0080ff",
  warning: "#ffff00",
  error: "#ff0000",
};

/** The page's style can't say what is under the mouse here, so its policy is off. */
test.use({ bypassCSP: true });

/** Every text in view: its color, and that of what is behind it. */
const textsInView = (page: Page) =>
  page.evaluate(async () => {
    // A dialog fades in, and a button goes from one color to the next.
    for (let waits = 0; waits < 50 && document.getAnimations().length > 0; waits++)
      await new Promise((done) => setTimeout(done, 20));
    const isClear = (color: string) => color === "none" || color === "transparent" || /^rgba\(.*, 0\)$|\/ 0\)$/.test(color);
    const found: { text: string; ink: string; on: string }[] = [];
    const walker = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT);
    while (walker.nextNode()) {
      const text = walker.currentNode.textContent!.trim();
      const element = walker.currentNode.parentElement!;
      // The cards of the other themes have the colors of those.
      if (!text || element.closest(".theme-card, script, style")) continue;
      const range = document.createRange();
      range.selectNodeContents(walker.currentNode);
      const box = range.getClientRects()[0];
      if (!box || box.width === 0) continue;
      const stack = document.elementsFromPoint(box.x + Math.min(3, box.width / 2), box.y + box.height / 2);
      const at = stack.indexOf(element);
      if (at < 0) continue;
      let isFaded = false;
      for (let up: Element | null = element; up; up = up.parentElement) isFaded ||= getComputedStyle(up).opacity !== "1";
      // What was skipped or can't be pressed is faded, and WCAG asks nothing of it.
      if (isFaded) continue;
      const isDrawn = (it: Element) => it instanceof SVGElement && !(it instanceof SVGSVGElement);
      const style = getComputedStyle(element);
      const ink = isDrawn(element) ? style.fill : style.color;
      const behind = stack.slice(at).filter((it) => !(it instanceof SVGTextContentElement));
      const colors = behind.map((it) => (isDrawn(it) ? getComputedStyle(it).fill : getComputedStyle(it).backgroundColor));
      found.push({ text: text.slice(0, 40), ink, on: colors.find((color) => !isClear(color)) ?? "none" });
    }
    return found;
  });

const isSame = (color: string, other: ReturnType<typeof paintColor>) => {
  const read = parseColor(color);
  return read !== null && colorDistance(read, other) < 0.004;
};
const isListed = ({ ink, on }: { ink: string; on: string }) =>
  // Its color was chosen for the fill.
  FILLS.some((fill) => isSame(on, paintColor(fill, MARKS)) && isSame(ink, parseColor(textOn(MARKS[fill], MARKS))!)) ||
  PAIRS.some((pair) => isSame(ink, paintColor(pair.ink, MARKS)) && isSame(on, paintColor(pair.on.paint, MARKS)));

/** Opens the page in the marked colors. */
async function open(page: Page, address = "") {
  await page.goto(`/?platform=linux&theme=marks${address}`);
  await page.waitForSelector("html[data-ready]");
  await page.addStyleTag({ content: "* { pointer-events: auto !important; }" });
  const lines = Object.entries(MARKS).map(([role, color]) => `${role} = "${color}"`);
  await page.evaluate((file) => void window.studioThemes.set("marks", file), `base = "nord"\n[colors]\n${lines.join("\n")}\n`);
  const background = () => page.evaluate(() => document.documentElement.style.getPropertyValue("--c-background"));
  await expect.poll(background).toBe(MARKS.background);
}

async function expectAllListed(page: Page, what: string) {
  const texts = await textsInView(page);
  expect(texts.length, what).toBeGreaterThan(3);
  const missing = texts.filter((text) => !isListed(text));
  expect(missing, `${what}: put these pairs of colors in src/themes/contrast.ts`).toEqual([]);
}

test("the contrast of every text on every screen is checked", async ({ page }) => {
  await open(page);
  for (const key of ["0", "1", "2", "3", "4"]) {
    await page.keyboard.press(key);
    await expectAllListed(page, `the screen ${key}`);
  }
  const dialog = page.getByRole("dialog");
  for (const [key, name] of [
    ["?", "Help"],
    ["Control+k", "Commands"],
  ] as const) {
    await page.keyboard.press(key);
    await expect(dialog).toHaveAccessibleName(name);
    await expectAllListed(page, name);
    await page.keyboard.press("Escape");
    await expect(dialog).toHaveCount(0);
  }
  await page.evaluate(() => void window.studioThemes.set("bad", "nonsense"));
  await page.keyboard.press("Control+,");
  await expect(page.getByRole("region", { name: "Files With a Mistake" })).toBeVisible();
  await expectAllListed(page, "the settings");
  await page.getByRole("option", { name: "Nord" }).click();
  await page.getByRole("option", { name: "marks" }).click();
  await page.keyboard.press("d");
  await expectAllListed(page, "the name of a theme");
});

test("and of every text on the Write screen", async ({ page }) => {
  await open(page);
  await page.keyboard.press("Control+o");
  await expect(page.getByRole("treeitem", { name: "review" })).toBeVisible();
  for (const step of ["goal", "review", "follow_up"]) {
    await page.locator(".tree-row", { hasText: step }).first().click();
    await expectAllListed(page, `the step ${step}`);
  }
  await page.locator(".cm-line", { hasText: "max_iterations: 3" }).click();
  await page.keyboard.press("End");
  for (let letter = 0; letter < "ions: 3".length; letter++) await page.keyboard.press("Backspace");
  await page.keyboard.type("oins: 3");
  await expect(page.locator(".problem-box")).toBeVisible();
  await expectAllListed(page, "a problem");
  await page.keyboard.press("Control+f");
  await expectAllListed(page, "Find");
  await page.keyboard.press("Escape");
  await page.keyboard.press("Control+n");
  await expectAllListed(page, "a new document");
});

for (const run of ["review", "plan", "ended"])
  test(`and of every text of a run on the drawing (${run})`, async ({ page }) => {
    await open(page, `&drawing=issue&run=${run}`);
    await expectAllListed(page, run);
  });

test("and of the model before a run, and of the list of models", async ({ page }) => {
  await open(page, "&folder=pi&steps=2&leaves=yes&ollama=off");
  await page.keyboard.press("Control+o");
  await expect(page.getByRole("treeitem", { name: "review" })).toBeVisible();
  await page.keyboard.press("Control+Shift+Enter");
  await expect(page.getByRole("dialog")).toContainText("Its prompts go to Anthropic, through pi.");
  await expectAllListed(page, "the model before a run");
  await page.getByRole("button", { name: "Change…" }).click();
  await expect(page.getByRole("combobox")).toBeFocused();
  await page.keyboard.type("opus");
  await expect(page.getByRole("radio", { name: "high", exact: true })).toBeAttached();
  await expect(page.getByText("Ollama isn’t running.").first()).toBeVisible();
  await expectAllListed(page, "the list of models");
  await page.keyboard.press("Escape");
  await page.keyboard.press("Escape");
  await page.keyboard.press("Escape");
  await expect(page.getByRole("dialog")).toHaveCount(0);
  await page.keyboard.press("Control+,");
  await expect(page.getByRole("region", { name: "Model" })).toContainText("qwen4 · Ollama");
  await expectAllListed(page, "the Studio's own model");
});

test("and of every text on the screens for runs", async ({ page }) => {
  // At its own speed the run stays where it is while one looks; the second is over at once.
  await open(page, "&needs=many");
  await page.keyboard.press("Control+o");
  await expect(page.getByRole("treeitem", { name: "review" })).toBeVisible();
  await page.keyboard.press("Control+Enter");
  await expect(page.getByRole("dialog")).toContainText("It uses:");
  await expectAllListed(page, "what a document needs");
  await page.getByRole("button", { name: "Allow and Run" }).click();
  await expect(page.getByRole("banner")).toContainText("Running");
  await expectAllListed(page, "a run that begins");
  await page.keyboard.press("0");
  await expect(page.getByRole("group", { name: "Running" })).toBeVisible();
  await expectAllListed(page, "the runs");
  await page.getByRole("option", { name: /budding-desert/ }).dblclick();
  await expect(page.getByRole("tab", { name: "Flow" })).toHaveAttribute("aria-selected", "true");
  await expect(page.getByRole("region", { name: "Step", exact: true })).toContainText("coverage");
  await expectAllListed(page, "a run that failed");
  await page.keyboard.press("3");
  await page.getByRole("treeitem", { name: /^coverage|failed coverage/ }).click();
  await expect(page.getByRole("region", { name: "Value", exact: true })).toContainText("nothing: the step failed");
  await expectAllListed(page, "a value that failed");
});

test("and of a run that has ended", async ({ page }) => {
  await open(page, "&speed=400");
  await page.keyboard.press("Control+o");
  await expect(page.getByRole("treeitem", { name: "review" })).toBeVisible();
  await page.keyboard.press("Control+Enter");
  await page.getByRole("dialog").getByRole("button", { name: "Run" }).click();
  await expect(page.getByRole("banner")).toContainText("Ended");
  await page.getByRole("button", { name: /3 new steps/ }).click();
  await expect(page.getByRole("region", { name: "Plan 1" })).toBeVisible();
  await expectAllListed(page, "a plan");
  const step = page.getByRole("region", { name: "Step", exact: true });
  await page
    .getByRole("listbox", { name: "Steps of the run" })
    .getByRole("option", { name: /review/ })
    .click();
  for (const tab of ["Prompt", "Reply", "Reads", "Record"]) {
    await step.getByRole("tab", { name: tab }).click();
    await expectAllListed(page, `a step's ${tab}`);
  }
  await page.locator('[data-step="effects[1].then[0].while"]').click();
  await expect(page.getByRole("region", { name: "Decision" })).toBeVisible();
  await expectAllListed(page, "a decision");
  await page.keyboard.press("3");
  await page
    .getByRole("treeitem", { name: /^review/ })
    .nth(1)
    .click();
  await expect(page.getByRole("region", { name: "Value", exact: true })).toContainText("Holds");
  await expectAllListed(page, "a value");
});

test("and of a step that is tried, and of a run that goes on after it", async ({ page }) => {
  await open(page, "&speed=400&tries=yes&failed=yes&notes=yes");
  await page.keyboard.press("Control+o");
  await expect(page.getByRole("treeitem", { name: "review" })).toBeVisible();
  await page.keyboard.press("Control+Enter");
  await page.getByRole("dialog").getByRole("button", { name: "Run" }).click();
  await expect(page.getByRole("banner")).toContainText("Ended");
  await page
    .getByRole("listbox", { name: "Steps of the run" })
    .getByRole("option", { name: /review/ })
    .click();
  await page.getByRole("button", { name: "The time before" }).click();
  await expect(page.getByRole("region", { name: "Step", exact: true })).toContainText("2 of 3");
  await page.keyboard.press("r");
  await expect(page.locator(".try-card")).toHaveCount(3);
  await page.locator(".prompt-editor .cm-line").nth(1).click();
  await page.keyboard.type("Look again. ");
  await expect(page.locator(".prompt-added")).not.toHaveCount(0);
  await page.locator(".prompt-editor .cm-line").nth(2).click();
  await page.keyboard.type("Then say why. ");
  await expectAllListed(page, "the tries of a step");
  await page.keyboard.press("Escape");
  await page.keyboard.press("m");
  await expect(page.getByRole("dialog", { name: "Add a Model" }).getByRole("option").first()).toBeVisible();
  await expectAllListed(page, "the models");
  await page.keyboard.press("Escape");
  await expect(page.getByRole("dialog")).toHaveCount(0);
  await page.locator(".try-card").nth(1).getByRole("button", { name: /Go On/ }).click();
  await expect(page.getByRole("dialog", { name: "Go On from Here" })).toContainText("clean_up has run since");
  await expectAllListed(page, "what there is to say before a new run");
  await page.getByRole("button", { name: "Allow and Go On" }).click();
  await expect(page.getByRole("region", { name: "Value", exact: true })).toContainText("What stays the same");
  await expect(page.getByRole("banner")).toContainText("Ended 25.6s");
  await expectAllListed(page, "a run that goes on");
});

test("and of a question in the Flow, in Runs and in Write", async ({ page }) => {
  await open(page, "&asks=all");
  await page.keyboard.press("0");
  await expect(page.getByRole("group", { name: "Waiting for You" })).toBeVisible();
  await expectAllListed(page, "the questions of all runs");
  await page.keyboard.press("a");
  const box = page.locator(".question-box");
  await expect(box).toBeVisible();
  await expectAllListed(page, "a question beside the runs");
  await page.keyboard.press("Control+Enter");
  await expect(box.getByText(/needs an answer/)).toBeVisible();
  await expectAllListed(page, "a field with a mistake");
  await page.keyboard.press("Control+o");
  await page.getByRole("treeitem", { name: "release.yml" }).click();
  await page.locator(".tree-row", { hasText: "page" }).first().click();
  // Off the bracket that the step begins with, whose mark isn't looked at here.
  await page.locator(".cm-line", { hasText: "name: page" }).click();
  await expect(page.getByRole("radio", { name: "Stop Here" })).toBeVisible();
  await expectAllListed(page, "a form in Write");
  await page.keyboard.press("Control+Enter");
  await page.getByRole("dialog").getByRole("button", { name: "Run" }).click();
  await expect(page.getByRole("banner")).toContainText("Waits for You");
  await expect(box).toBeVisible();
  await expectAllListed(page, "a question in the Flow");
});

test("and of every kind of field", async ({ page }) => {
  await page.setViewportSize({ width: 1000, height: 2400 });
  for (const form of ["every_kind", "pages", "big"]) {
    await open(page, `&form=${form}`);
    await page.locator("[data-field] :is(input, textarea)").first().focus();
    await expectAllListed(page, form);
    await page.keyboard.press("Control+Enter");
    if (form !== "big") await expect(page.getByText(/needs an answer/).first()).toBeVisible();
    await expectAllListed(page, `${form}, after a try`);
  }
  await page.getByRole("combobox").press("Enter");
  await expect(page.locator(".options-chosen")).toBeVisible();
  await expectAllListed(page, "an option of many");
});
