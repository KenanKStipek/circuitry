import { expect, type Page } from "@playwright/test";
import { pane, run, test } from "./run-page";

const box = (page: Page, id: string) => page.locator(`[data-step="${id}"]`);
const REVIEW = "effects[1].then[0].body[1]";

test("a run is followed on its document, until somebody looks at a step", async ({ page }) => {
  await run(page, 37_500);
  await expect(pane(page, "Flow")).toContainText("Following");
  await expect(box(page, REVIEW)).toHaveAttribute("aria-pressed", "true");
  await expect(pane(page, "Step")).toContainText("triage › fix › pass 2 › review");
  await expect(pane(page, "Step").getByRole("tabpanel")).toContainText("One change: pass flags=re.ASCII to re.fullmatch.");
  await expect(page.getByRole("option", { selected: true })).toContainText("review");

  await page.getByRole("option", { name: /goal/ }).click();
  await expect(pane(page, "Flow")).toContainText("As It Runs");
  await page.clock.runFor(10_000);
  await expect(page.getByRole("option", { selected: true })).toContainText("goal");
  await page.keyboard.press("f");
  await expect(pane(page, "Step")).toContainText("pass 3 › patch");
});

test("a decision says what it read, what it was, and what else could have been", async ({ page }) => {
  await run(page, 90_000);
  await box(page, "effects[1].then[0].while").click();
  const decision = pane(page, "Decision");
  await expect(decision).toContainText("Does this review ask for a change?");
  await expect(decision).toContainText("Pass 4 of 5 would have started with patch.");
  await decision.getByRole("button", { name: /^pass 1/ }).click();
  await expect(decision).toContainText("The loop would have ended after 1 pass.");
  await expect(decision).toContainText("prime.triage.fix.value.iterations 3");
  await decision.getByRole("button", { name: /One change requested/ }).click();
  await expect(pane(page, "Step")).toContainText("pass 1 › review");
});

test("the story leads to the plan that a model wrote, and to the prompt for it", async ({ page }) => {
  await run(page, 90_000);
  await pane(page, "Story")
    .getByRole("button", { name: /3 new steps/ })
    .click();
  await expect(pane(page, "Plan 1")).toContainText("✓ valid · 3 steps of 4 allowed");
  await expect(pane(page, "Plan 1")).toContainText("name: issue_reply");
  await page.getByRole("button", { name: "Show the Prompt" }).click();
  await pane(page, "Step").getByRole("tab", { name: "Prompt" }).click();
  await expect(pane(page, "Step").getByRole("tabpanel")).not.toBeEmpty();
  await page.getByRole("button", { name: "Show the Plan" }).click();
  await expect(pane(page, "Plan 1")).toBeVisible();
});

test("the timeline leads to a pass, and can be looked at closely", async ({ page }) => {
  await run(page, 90_000);
  const timeline = pane(page, "Timeline");
  const second = timeline.getByRole("button", { name: /^pass 2 · patch/ });
  const before = (await second.boundingBox())!.width;
  await timeline.getByRole("button", { name: "Zoom in" }).click();
  await expect.poll(async () => (await second.boundingBox())!.width).toBeGreaterThan(before * 1.4);
  await second.click();
  await expect(pane(page, "Step")).toContainText("pass 2 › patch");
});

test("the steps are gone through with the keys alone", async ({ page }) => {
  await run(page, 90_000);
  const outline = page.getByRole("listbox", { name: "Steps of the run" });
  await expect(outline).toBeFocused();
  await page.keyboard.press("Home");
  await page.keyboard.press("ArrowDown");
  await expect(pane(page, "Decision")).toContainText("triage");
  await page.keyboard.press("Home");
  await expect(pane(page, "Step")).toContainText("goal");
  // Into the drawing, along a wire, into the steps of a box and out again.
  await page.keyboard.press("Enter");
  await expect(box(page, "effects[0]")).toBeFocused();
  await page.keyboard.press("ArrowRight");
  await expect(box(page, "effects[1]")).toBeFocused();
  await expect(box(page, "effects[1]")).toHaveAttribute("aria-pressed", "true");
});

test("while a run goes only what changes is drawn again", async ({ page }) => {
  await run(page, 36_000);
  await page.evaluate(() => {
    const drawn = new Set<string>();
    Object.assign(window, { drawn });
    new MutationObserver((changes) => {
      for (const { target } of changes) {
        const element = target instanceof Element ? target : target.parentElement;
        const part = element?.closest("[data-step], .bar, [role=option], .story-line, .pane, header, .totals");
        drawn.add(part?.getAttribute("data-step") ?? part?.id ?? "");
      }
    }).observe(document.body, { subtree: true, childList: true, characterData: true, attributes: true });
  });
  // The review is written now, in the second pass.
  await page.clock.runFor(1_500);
  const drawn = await page.evaluate(() => [...(window as unknown as { drawn: Set<string> }).drawn]);
  expect(drawn).toContain(REVIEW);
  expect(drawn).toContain(`outline-${REVIEW}`);
  for (const still of ["effects[0]", "effects[1].then[0].body[0]", "effects[1].then[1]", "effects[2]"]) {
    expect(drawn).not.toContain(still);
    expect(drawn).not.toContain(`outline-${still}`);
  }
});

test("a model that has said nothing for a while is news, and no more than that", async ({ page }) => {
  await run(page, 36_000, "&silent=yes");
  const step = pane(page, "Step");
  await expect(step).toContainText("● Running · thinking · ");
  await expect(step).not.toContainText("Nothing has come");
  await page.clock.runFor(130_000);
  const line = box(page, REVIEW).locator(".line");
  await expect(line).toHaveText("nothing for 2m");
  await expect(step).toContainText(/Nothing has come from the model for 2m 1\ds\./);
  // What is said is of the program that the step runs with.
  await expect(step).toContainText("claude_code / sonnet");
  await expect(step).toContainText("Claude Code prints nothing");
  await expect(step).toContainText("The call ends by itself 20 minutes after its start");
  await expect(step.locator(".step-wait code")).toHaveText("timeout_ms");
  await expect(step).not.toContainText("thinking · ");
  await expect(page.getByRole("status", { name: "What the Run Does" })).toHaveText("review: nothing from its model for a while");
  // It looks like any other text, not like a failure.
  const color = (of: typeof line) => of.evaluate((element) => getComputedStyle(element).color);
  const said = step.getByText("Nothing has come");
  expect(await color(said)).toBe(await color(step));
  // The seconds count where one looks, and not in the name that a screen reader reads.
  const name = await box(page, REVIEW).getAttribute("aria-label");
  const before = await said.textContent();
  await page.clock.runFor(1_000);
  await expect(said).not.toHaveText(before!);
  await page.clock.runFor(60_000);
  await expect(line).toHaveText("nothing for 3m");
  await expect(box(page, REVIEW)).toHaveAttribute("aria-label", name!);
  expect(name).not.toMatch(/\d+s/);
});

test("a run is stopped with the button", async ({ page }) => {
  await run(page, 20_000);
  await page.getByRole("button", { name: "■ Stop" }).click();
  await expect(page.getByRole("banner")).toContainText("Stopped");
  await expect(page.getByRole("button", { name: "▶ Run Again" })).toBeVisible();
});

test("everything of a run fits in the smallest window", async ({ page }) => {
  await page.setViewportSize({ width: 960, height: 600 });
  await run(page, 37_500);
  // On macOS the window's buttons are in the same line.
  await page.locator(".top").evaluate((top) => top.classList.add("with-window-buttons"));
  // The engine with the longer name.
  await page.locator(".run-engine").evaluate((engine) => (engine.textContent = "electricity"));
  await expect(page.locator(".run-engine")).toBeInViewport({ ratio: 1 });
  await page.getByRole("button", { name: "Document", exact: true }).click();
  await expect(page.getByRole("dialog", { name: "Document" }).getByRole("option", { name: /review/ })).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(page.getByRole("button", { name: "■ Stop" })).toBeInViewport({ ratio: 1 });
  await expect(page.getByRole("banner")).toContainText("Running");
});

test("the answers of a decision stay inside their pane in the smallest window", async ({ page }) => {
  await page.setViewportSize({ width: 960, height: 600 });
  await run(page, 90_000);
  await box(page, "effects[1].then[0].while").click();
  const decision = pane(page, "Decision");
  await expect(decision).toContainText("ends after 3 passes");
  const rows = decision.locator(".answer-row");
  await expect(rows).toHaveCount(3);
  const edge = await decision.locator(".whole").evaluate((asked) => asked.getBoundingClientRect().right);
  for (const row of await rows.all()) {
    expect(await row.evaluate((row) => row.getBoundingClientRect().right)).toBeLessThanOrEqual(edge + 0.5);
    expect(await row.evaluate((row) => row.scrollWidth - row.clientWidth)).toBe(0);
  }
});

test.describe("pictures", () => {
  // For a picture Playwright adds a style of its own, which the page's policy refuses.
  test.use({ bypassCSP: true });
  for (const theme of ["catppuccin-mocha", "gruvbox-light"]) {
    test(`Flow looks as designed in ${theme}`, async ({ page }) => {
      await run(page, 37_500, `&theme=${theme}`, true);
      await expect.soft(page).toHaveScreenshot(`flow-review-${theme}.png`);
      await page.clock.runFor(32_500);
      await pane(page, "Story")
        .getByRole("button", { name: /3 new steps/ })
        .click();
      // A button acts on a timer of its own, and the clock stands still.
      await page.clock.runFor(1);
      await expect(pane(page, "Plan 1")).toBeVisible();
      await expect.soft(page).toHaveScreenshot(`flow-plan-${theme}.png`);
      await page.clock.runFor(20_000);
      await box(page, "effects[1].then[0].while").click();
      await expect(pane(page, "Decision")).toBeVisible();
      await expect.soft(page).toHaveScreenshot(`flow-why-${theme}.png`);
    });
  }
});
