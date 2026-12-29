import { expect, type Page } from "@playwright/test";
import { pane, run, test } from "./run-page";

const NEWER = "Ask for one change only if a caller would notice it. Otherwise approve it.";

/** Selects the review of the second pass, of the run that has ended. */
async function selectReview(page: Page) {
  await pane(page, "Timeline")
    .getByRole("button", { name: /^pass 2 · review/ })
    .click();
  await page.clock.runFor(1);
  await expect(pane(page, "Step")).toContainText("2 of 3");
}
/** Runs the document to its end, and opens the view for trying the review of the second pass. */
async function tryReview(page: Page, address = "", isPicture = false) {
  await run(page, 90_000, address, isPicture);
  await selectReview(page);
  await page.keyboard.press("r");
  await expect(pane(page, "Prompt")).toBeVisible();
  await page.clock.runFor(100);
}
const card = (page: Page, name: string | RegExp) =>
  page.locator(".try-card").filter({ has: page.getByRole("heading", { name }) });
const editor = (page: Page) => page.getByRole("textbox", { name: "The prompt" });

/** Writes another second line into the prompt, with the keys alone. */
async function change(page: Page) {
  await expect(editor(page)).toBeFocused();
  await page.keyboard.press("ControlOrMeta+Home");
  await page.keyboard.press("ArrowDown");
  // The first line can take two rows.
  await page.keyboard.press("ArrowDown");
  await page.keyboard.press("Home");
  await page.keyboard.press("Shift+End");
  await page.keyboard.type(NEWER);
  await page.clock.runFor(100);
}

test("a step is tried with the keys alone, and one goes on with the reply", async ({ page }) => {
  await run(page, 90_000);
  const outline = page.getByRole("listbox", { name: "Steps of the run" });
  await outline.focus();
  await page.keyboard.press("Home");
  for (let step = 0; step < 4; step++) await page.keyboard.press("ArrowDown");
  await expect(outline.getByRole("option", { selected: true })).toContainText("review");
  await page.getByRole("button", { name: "The time before" }).press("Enter");
  await page.keyboard.press("r");
  await expect(page.getByRole("banner")).toContainText("review, as in parse_duration, pass 2");

  await change(page);
  await expect(page.locator(".prompt-removed")).toHaveText("Ask for one change, or approve it.");
  await expect(page.locator(".cm-line.prompt-added")).toHaveText(NEWER);
  await page.keyboard.press("Escape");
  await expect(card(page, "As It Ran")).toBeFocused();
  await page.keyboard.press("m");
  const models = page.getByRole("dialog", { name: "Add a Model" });
  await expect(models.getByRole("combobox", { name: /Find a model/ })).toBeFocused();
  await expect(models.getByRole("option", { selected: true })).toContainText("molmo3:8b");
  await page.keyboard.press("Enter");
  const tried = card(page, "Your Prompt");
  await expect(tried).toContainText("ollama / molmo3:8b, on this Mac");
  await expect(tried).toHaveAttribute("aria-current", "true");
  await page.clock.runFor(1_000);
  await expect(tried.getByRole("button", { name: "■ Stop" })).toBeVisible();
  // It goes on while one looks at something else.
  await page.keyboard.press("Escape");
  await expect(page.getByRole("tab", { name: "Flow" })).toHaveAttribute("aria-selected", "true");
  await page.clock.runFor(60_000);
  await expect(page.getByRole("status", { name: "What a Try Does" })).toContainText(/done after 3\.7s\. Does .* no, go on/);
  await page.keyboard.press("r");
  await expect(tried).toContainText("Approved.");
  await expect(page.locator(".cm-line.prompt-added")).toHaveText(NEWER);
  await page.keyboard.press("Escape");
  await page.keyboard.press("g");
  await expect(page.getByRole("banner")).toContainText("from parse_duration");
  await expect(page.getByRole("tab", { name: "Flow" })).toHaveAttribute("aria-selected", "true");
});

test("a try is stopped and closed, and the focus stays on the replies", async ({ page }) => {
  await tryReview(page);
  await page.keyboard.press("Control+Enter");
  const tried = card(page, "The Same Prompt");
  await expect(tried).toContainText("claude_code / sonnet");
  await page.keyboard.press("Escape");
  await expect(tried).toBeFocused();
  await page.clock.runFor(1_000);
  await expect(tried).toContainText("1.0s");
  await tried.getByRole("button", { name: "■ Stop" }).click();
  await page.clock.runFor(100);
  await expect(tried).toContainText("Stopped before it wrote anything.");
  await expect(tried).toBeFocused();
  await expect(tried.getByRole("button", { name: /Go On/ })).toHaveCount(0);
  await page.keyboard.press("ArrowLeft");
  await page.clock.runFor(100);
  await expect(card(page, "As It Ran")).toBeFocused();
  await page.keyboard.press("ArrowRight");
  await page.clock.runFor(100);
  await page.keyboard.press("x");
  await page.clock.runFor(100);
  await expect(page.locator(".try-card")).toHaveCount(1);
  await expect(card(page, "As It Ran")).toBeFocused();
});

test("what there is to say is said once, before it starts", async ({ page }) => {
  await tryReview(page, "&notes=yes");
  await page.keyboard.press("Control+Enter");
  const dialog = page.getByRole("dialog", { name: "Try One Step" });
  await expect(dialog).toContainText("clean_up has run since, at the end of the earlier run");
  await expect(dialog).toContainText("room starts again from its first step");
  await dialog.getByRole("button", { name: "Cancel" }).click();
  await page.clock.runFor(500);
  await expect(page.locator(".try-card")).toHaveCount(1);
  await page.keyboard.press("Control+Enter");
  await page.clock.runFor(100);
  await expect(dialog.getByRole("button", { name: "Allow and Try" })).toBeFocused();
  await page.keyboard.press("Enter");
  await expect(page.locator(".try-card")).toHaveCount(2);
});

test("the prompt is kept in the document, where it is one step to undo", async ({ page }) => {
  await tryReview(page);
  await expect(page.getByRole("button", { name: "Keep This Prompt" }).first()).toBeDisabled();
  await change(page);
  await page.keyboard.press("Control+s");
  await expect(page.getByText(/Kept in issue\.yml\. It isn’t saved yet/)).toBeVisible();
  await page.keyboard.press("1");
  // The editor of the prompt still has the focus, and a key without Control is a letter there.
  await expect(pane(page, "Prompt")).toContainText("approve it.1");
  await page.keyboard.press("Backspace");
  await page.keyboard.press("Escape");
  await page.keyboard.press("1");
  const text = page.getByRole("region", { name: "Text", exact: true });
  await expect(page.getByRole("banner")).toContainText("edited");
  const line = text.locator(".cm-line", { hasText: NEWER });
  await line.scrollIntoViewIfNeeded().catch(() => {});
  await expect(line).toHaveCount(1);
  await line.click();
  await page.keyboard.press("ControlOrMeta+z");
  await expect(line).toHaveCount(0);
  await expect(text.locator(".cm-line", { hasText: "Ask for one change, or approve it." })).toHaveCount(1);
  await expect(page.getByRole("banner")).not.toContainText("edited");
});

test("a step is tried from the Store and from the Write screen, and one comes back there", async ({ page }) => {
  await run(page, 90_000);
  await page.keyboard.press("3");
  await page
    .getByRole("treeitem", { name: /^review/ })
    .nth(1)
    .click();
  await page.keyboard.press("r");
  await expect(page.getByRole("banner")).toContainText("review, as in parse_duration, pass 2");
  await page.getByRole("button", { name: "Back" }).click();
  await expect(page.getByRole("tab", { name: "Store" })).toHaveAttribute("aria-selected", "true");

  await page.keyboard.press("1");
  await page.locator(".tree-row", { hasText: "review" }).first().click();
  // What the step did in the latest run is looked up first.
  await expect(page.getByRole("button", { name: "Try This Step" })).toBeVisible();
  await page.keyboard.press("r");
  await expect(page.getByRole("banner")).toContainText("review, as in parse_duration, pass 3");
  await page.getByRole("button", { name: "Back" }).click();
  await expect(page.getByRole("tab", { name: "Write" })).toHaveAttribute("aria-selected", "true");
});

test("a new run goes on with another value, and says what it comes from and what follows", async ({ page }) => {
  await run(page, 90_000);
  await selectReview(page);
  await page.keyboard.press("g");
  const dialog = page.getByRole("dialog", { name: "Go On from Here" });
  await expect(dialog).toContainText(
    "Reused, and not paid again: 4 steps · 22.3s · 17.4 kt · $0.06. The earlier run stays as it is.",
  );
  await dialog.getByRole("button", { name: "Give It a Value" }).click();
  await page.clock.runFor(100);
  await expect(dialog.getByRole("button", { name: "Give It a Value" })).toHaveAttribute("aria-pressed", "true");
  const value = dialog.getByRole("textbox", { name: "Its value" });
  await expect(value).toHaveValue(/One change/);
  await value.fill("**Approve.** The docstring and the test are both there.");
  await page.keyboard.press("Control+Enter");
  await expect(page.getByRole("banner")).toContainText("quiet-otter");
  await page.clock.runFor(17_100);

  const shown = pane(page, "Value");
  await expect(shown.getByRole("group", { name: "As it ran" })).toContainText("One change:");
  await expect(shown.getByRole("group", { name: "Edited by you" })).toContainText("Approve. The docstring");
  await expect(shown.getByRole("listitem")).toHaveText([
    "◆ Does this review ask for a change? → no",
    "⟳ follow_up · plan 1 of 3",
    "· 3 new steps, checked",
  ]);
  await expect(shown).toContainText("parse_duration is untouched: this is a new run beside it.");
  await expect(page.getByRole("option", { name: /review/ })).toContainText("edited");
  await expect(pane(page, "Flow")).toContainText("Going On from Pass 2");
  await expect(page.locator(".totals")).toContainText("since pass 2");
  await expect(page.locator(".totals")).toContainText("reused 22.3s, 17.4 kt, $0.06");

  const timeline = pane(page, "Timeline");
  await expect(timeline).toContainText("pass 2 › review, edited by you");
  await timeline.getByRole("button", { name: /^propose_steps/ }).click();
  await expect(pane(page, "Plan 1")).toBeVisible();
  await timeline.getByRole("button", { name: "Every Call" }).click();
  await expect(timeline.getByRole("button", { name: "Zoom in" })).toBeVisible();
  await timeline.getByRole("button", { name: "Two Runs" }).click();
  await timeline.getByRole("button", { name: "parse_duration" }).click();
  await expect(page.getByRole("banner")).toContainText("Ended 1m22s");
  await expect(page.getByRole("banner")).not.toContainText("from");
});

test("replies that are written don't draw the prompt again", async ({ page }) => {
  // Like this each of the three is written twelve times a second.
  await tryReview(page, "&tries=yes&speed=3");
  for (let count = 1; count <= 3; count++) {
    await page.keyboard.press("Control+Enter");
    await expect(page.locator(".try-card")).toHaveCount(count + 3);
  }
  await page.clock.runFor(26_000);
  await expect(page.locator(".try-card .caret")).toHaveCount(3);
  await page.evaluate(() => {
    const drawn = { editor: 0, replies: 0 };
    Object.assign(window, { drawn });
    const watch = (where: string, count: () => void) =>
      new MutationObserver((changes) => changes.forEach(count)).observe(document.querySelector(where)!, {
        subtree: true,
        childList: true,
        characterData: true,
        attributes: true,
      });
    watch(".try-left", () => drawn.editor++);
    watch(".try-columns", () => drawn.replies++);
  });
  await page.clock.runFor(8_000);
  const drawn = await page.evaluate(() => (window as unknown as { drawn: { editor: number; replies: number } }).drawn);
  expect(drawn.replies).toBeGreaterThan(100);
  expect(drawn.editor).toBe(0);
});

test("the replies scroll in the smallest window, and the prompt stays", async ({ page }) => {
  await page.setViewportSize({ width: 960, height: 600 });
  await tryReview(page, "&tries=yes");
  await expect(page.locator(".try-card.on")).toBeInViewport({ ratio: 0.9 });
  await expect(card(page, "As It Ran")).not.toBeInViewport({ ratio: 0.5 });
  await expect(page.getByRole("button", { name: "Keep This Prompt" }).first()).toBeInViewport({ ratio: 1 });
  await expect(page.getByRole("button", { name: "▶ Try Again" })).toBeInViewport({ ratio: 1 });
  await expect(page.getByRole("button", { name: /Commands/ })).toBeInViewport({ ratio: 1 });
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
});

test("a run that goes on fits in the smallest window", async ({ page }) => {
  await page.setViewportSize({ width: 960, height: 600 });
  await run(page, 90_000);
  await selectReview(page);
  await page.keyboard.press("g");
  await page.getByRole("dialog", { name: "Go On from Here" }).getByRole("button", { name: "Go On" }).click();
  const top = page.getByRole("banner");
  await expect(top).toContainText("quiet-otter");
  // On macOS the window's buttons are in the same line.
  await page.locator(".top").evaluate((top) => top.classList.add("with-window-buttons"));
  await page.clock.runFor(17_100);
  await expect(top.getByRole("button", { name: "■ Stop" })).toBeInViewport({ ratio: 1 });
  await expect(top.getByRole("button", { name: /^from/ })).toBeInViewport({ ratio: 1 });
  await page.clock.runFor(20_000);
  await expect(top.getByRole("button", { name: "▶ Run Again" })).toBeInViewport({ ratio: 1 });
});

test.describe("pictures", () => {
  // For a picture Playwright adds a style of its own, which the page's policy refuses.
  test.use({ bypassCSP: true });
  for (const theme of ["catppuccin-mocha", "gruvbox-light"]) {
    test(`Try looks as designed in ${theme}`, async ({ page }) => {
      await tryReview(page, `&tries=yes&theme=${theme}`, true);
      await change(page);
      await page.keyboard.press("Escape");
      await page.clock.runFor(100);
      await expect.soft(page).toHaveScreenshot(`try-${theme}.png`);
    });

    test(`Going on looks as designed in ${theme}`, async ({ page }) => {
      await run(page, 90_000, `&theme=${theme}`, true);
      await selectReview(page);
      await page.keyboard.press("g");
      await page.clock.runFor(100);
      await page.getByRole("button", { name: "Give It a Value" }).click();
      await page.clock.runFor(100);
      await page.getByRole("textbox", { name: "Its value" }).fill("**Approve.** The docstring and the test are both there.");
      await expect.soft(page).toHaveScreenshot(`go-on-dialog-${theme}.png`);
      await page.keyboard.press("Control+Enter");
      await expect(page.getByRole("banner")).toContainText("quiet-otter");
      await page.clock.runFor(17_100);
      await expect(pane(page, "Value")).toBeVisible();
      await expect.soft(page).toHaveScreenshot(`go-on-${theme}.png`);
    });
  }

  test("Try in a narrow window, and a try that failed", async ({ page }) => {
    await tryReview(page, "&tries=yes&failed=yes&theme=catppuccin-mocha", true);
    await expect(page.locator(".try-card.on")).toContainText("requires more system memory");
    await expect.soft(page).toHaveScreenshot("try-failed-catppuccin-mocha.png");
    await page.setViewportSize({ width: 1024, height: 768 });
    await page.keyboard.press("Escape");
    await page.clock.runFor(100);
    await expect.soft(page).toHaveScreenshot("try-narrow-catppuccin-mocha.png");
  });
});
