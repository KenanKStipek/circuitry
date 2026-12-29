import { expect, type Page } from "@playwright/test";
import { pane, run, test } from "./run-page";

const value = (page: Page, name: string | RegExp) => pane(page, "Store").getByRole("treeitem", { name });
const selected = (page: Page) => pane(page, "Store").getByRole("treeitem", { selected: true });

async function store(page: Page, milliseconds: number, address = "", isPicture = false) {
  await run(page, milliseconds, address, isPicture);
  await page.keyboard.press("3");
  await expect(selected(page)).toBeVisible();
}

test("the Store goes with what the run writes, until somebody looks at a value", async ({ page }) => {
  await store(page, 32_000);
  await expect(pane(page, "Store")).toContainText("Following");
  await expect(selected(page)).toContainText("patch");
  await expect(pane(page, "Value")).toContainText("triage › fix › pass 2 › patch");
  await page.clock.runFor(8_000);
  await expect(pane(page, "Value")).toContainText("triage › fix › pass 2 › review");

  await value(page, /^goal/).click();
  await page.clock.runFor(15_000);
  await expect(pane(page, "Value")).toContainText("{{prime.goal.value}}");
  await expect(pane(page, "Store")).not.toContainText("Following");
  await page.keyboard.press("f");
  await expect(selected(page)).toContainText("review");
});

test("a value is shown whole, with who wrote it, who reads it and its record", async ({ page }) => {
  await store(page, 90_000);
  await value(page, /^review 21:10:22/).click();
  const about = pane(page, "Value");
  await expect(about).toContainText("prompt · sonnet · 4.6 kt");
  await expect(about).toContainText("took 7.2s");
  await expect(about.getByRole("tabpanel")).toContainText("One change: pass flags=re.ASCII to re.fullmatch.");
  await about.getByRole("tab", { name: "Raw" }).click();
  await expect(about.getByRole("tabpanel")).toContainText("**One change:** pass `flags=re.ASCII`");
  await about.getByRole("tab", { name: "Record" }).click();
  await expect(about.getByRole("tabpanel")).toContainText("finish_reason");
  await about.getByRole("button", { name: "fix › while" }).click();
  await expect(page.getByRole("tab", { name: "Flow" })).toHaveAttribute("aria-selected", "true");
  await expect(pane(page, "Decision")).toBeVisible();
});

test("the keys select, fold and search", async ({ page }) => {
  await store(page, 90_000);
  await page.keyboard.press("Home");
  await expect(selected(page)).toContainText("input");
  await page.keyboard.press("ArrowLeft");
  await expect(selected(page)).toHaveAttribute("aria-expanded", "false");
  await expect(value(page, /^issue 2/)).toHaveCount(0);
  await page.keyboard.press("ArrowDown");
  await expect(selected(page)).toContainText("goal");
  await expect(pane(page, "Value")).toContainText("{{prime.goal.value}}");
  await page.keyboard.press("Enter");
  await expect(pane(page, "Value").getByRole("tabpanel")).toBeFocused();
  await page.keyboard.press("Escape");
  await expect(page.getByRole("tree", { name: "Values" })).toBeFocused();

  await page.keyboard.press("/");
  // A letter that is a key elsewhere is only a letter here.
  await page.keyboard.type("arabic-indic");
  await expect(value(page, /^review/)).toHaveCount(1);
  await expect(value(page, /^goal/)).toHaveCount(0);
  await page.keyboard.press("Enter");
  await page.keyboard.press("End");
  await expect(pane(page, "Value")).toContainText("pass 2 › review");
  await page.keyboard.press("Escape");
  await expect(value(page, /^goal/)).toHaveCount(1);
  await expect(value(page, /^issue 2/)).toHaveCount(0);
});

test("a value and its reference are copied", async ({ page, context, browserName }) => {
  if (browserName === "chromium") await context.grantPermissions(["clipboard-read", "clipboard-write"]);
  await store(page, 90_000);
  await value(page, /^goal/).click();
  await expect(pane(page, "Value")).toContainText("Holds");
  await page.keyboard.press("y");
  await expect(page.getByText("Copied {{prime.goal.value}}")).toBeVisible();
  await page.keyboard.press("c");
  await expect(page.getByText("Copied goal")).toBeVisible();
  if (browserName !== "chromium") return;
  expect(await page.evaluate(() => navigator.clipboard.readText())).toContain("Resolve this issue: parse_duration");
});

test("a picture that a value names is shown after a click", async ({ page }) => {
  await store(page, 90_000, "&picture=yes");
  await expect(pane(page, "Value").getByRole("img", { name: "out/dot.png" })).toHaveCount(0);
  await pane(page, "Value").getByRole("button", { name: "Show out/dot.png" }).click();
  const picture = pane(page, "Value").getByRole("img", { name: "out/dot.png" });
  await expect.poll(() => picture.evaluate((image: HTMLImageElement) => image.naturalWidth)).toBe(1);
});

test("the Store fits in the smallest window", async ({ page }) => {
  await page.setViewportSize({ width: 960, height: 600 });
  await store(page, 90_000);
  await expect(selected(page)).toBeInViewport({ ratio: 1 });
  await expect(pane(page, "Value").getByRole("tab", { name: "Record" })).toBeInViewport({ ratio: 1 });
});

test.describe("pictures", () => {
  // For a picture Playwright adds a style of its own, which the page's policy refuses.
  test.use({ bypassCSP: true });
  for (const theme of ["catppuccin-mocha", "gruvbox-light"]) {
    test(`Store looks as designed in ${theme}`, async ({ page }) => {
      await store(page, 90_000, `&theme=${theme}`, true);
      await value(page, /^review 21:10:22/).click();
      await expect(pane(page, "Value")).toContainText("took 7.2s");
      await expect.soft(page).toHaveScreenshot(`store-review-${theme}.png`);
    });
  }
});
