import { expect, test as base, type Page } from "@playwright/test";

/** Every test fails for what the page's policy blocks and for any error in the page. */
export const test = base.extend<{ problems: string[] }>({
  timezoneId: "UTC",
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
/**
 * Runs the document from the Write screen, and goes on to a moment of the recorded run. For a picture the time
 * then stands still, and the run began to the millisecond.
 */
export async function run(page: Page, milliseconds: number, address = "", isPicture = false) {
  await page.clock.install({ time: isPicture ? BEGAN.getTime() - 60_000 : BEGAN });
  await page.goto(`/?platform=linux${address}`);
  await page.waitForSelector("html[data-ready]");
  await page.keyboard.press("Control+o");
  await expect(page.getByRole("heading", { level: 1 })).toHaveText("issue.yml");
  await page.keyboard.press("Control+Enter");
  await expect(page.getByRole("dialog")).toBeVisible();
  if (isPicture) await page.clock.pauseAt(BEGAN);
  await page.getByRole("dialog").getByRole("button", { name: "Run" }).click();
  await expect(page.getByRole("tab", { name: "Flow" })).toHaveAttribute("aria-selected", "true");
  await page.clock.runFor(milliseconds);
}
export const pane = (page: Page, name: string) => page.getByRole("region", { name, exact: true });
