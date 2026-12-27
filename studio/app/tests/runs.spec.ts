import { expect, test as base, type Page } from "@playwright/test";

/** Every test fails for what the page's policy blocks and for any error in the page. */
const test = base.extend<{ problems: string[] }>({
  problems: [
    async ({ page }, use) => {
      const problems: string[] = [];
      page.on("pageerror", (error) => problems.push(error.message));
      page.on("console", (message) => {
        if (message.type() === "error" || message.type() === "warning") problems.push(message.text());
      });
      await use(problems);
      expect(problems).toEqual([]);
    },
    { auto: true },
  ],
});

/** When the recorded run began, so that its clocks are those of the pictures. */
const BEGAN = new Date("2026-12-24T21:09:43.500Z");
test.use({ timezoneId: "UTC" });

/** Runs the document from the Write screen, and goes on to a moment of the recorded run. */
async function run(page: Page, milliseconds: number, address = "") {
  await page.clock.install({ time: BEGAN });
  await page.goto(`/?platform=linux${address}`);
  await page.waitForSelector("html[data-ready]");
  await page.keyboard.press("Control+o");
  await expect(page.getByRole("heading", { level: 1 })).toHaveText("issue.yml");
  await page.keyboard.press("Control+Enter");
  await page.getByRole("dialog").getByRole("button", { name: "Run" }).click();
  await expect(page.getByRole("tab", { name: "Flow" })).toHaveAttribute("aria-selected", "true");
  await page.clock.runFor(milliseconds);
}
const pane = (page: Page, name: string) => page.getByRole("region", { name, exact: true });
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

test("a run is stopped with the button", async ({ page }) => {
  await run(page, 20_000);
  await page.getByRole("button", { name: "■ Stop" }).click();
  await expect(page.getByRole("banner")).toContainText("Stopped");
  await expect(page.getByRole("button", { name: "▶ Run Again" })).toBeVisible();
});

test("everything of a run fits in the smallest window", async ({ page }) => {
  await page.setViewportSize({ width: 960, height: 600 });
  await run(page, 37_500);
  await page.getByRole("button", { name: "Document", exact: true }).click();
  await expect(page.getByRole("dialog", { name: "Document" }).getByRole("option", { name: /review/ })).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(page.getByRole("button", { name: "■ Stop" })).toBeInViewport({ ratio: 1 });
  await expect(page.getByRole("banner")).toContainText("Running");
});

test.describe("pictures", () => {
  // For a picture Playwright adds a style of its own, which the page's policy refuses.
  test.use({ bypassCSP: true });
  for (const theme of ["catppuccin-mocha", "gruvbox-light"]) {
    test(`Flow looks as designed in ${theme}`, async ({ page }) => {
      await run(page, 37_500, `&theme=${theme}`);
      await expect(page).toHaveScreenshot(`flow-review-${theme}.png`);
      await page.clock.runFor(32_500);
      await pane(page, "Story")
        .getByRole("button", { name: /3 new steps/ })
        .click();
      await expect(page).toHaveScreenshot(`flow-plan-${theme}.png`);
      await page.clock.runFor(20_000);
      await box(page, "effects[1].then[0].while").click();
      await expect(page).toHaveScreenshot(`flow-why-${theme}.png`);
    });
  }
});
