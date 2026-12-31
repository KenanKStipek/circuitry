import { expect, type Page } from "@playwright/test";
import { pane, test } from "./run-page";

const model = (page: Page) => page.getByRole("dialog", { name: "Run" }).getByRole("region", { name: "Model" });
const field = (page: Page) => page.getByRole("combobox", { name: /Find a model/ });

/** The document in the Write screen, which has nothing to ask for but its input. */
async function openDocument(page: Page, address = "") {
  await page.goto(`/?platform=linux&speed=1000${address}`);
  await page.waitForSelector("html[data-ready]");
  await page.keyboard.press("Control+o");
  await expect(page.getByRole("heading", { level: 1 })).toHaveText("issue.yml");
}

test("a run gets another model with the keys alone, and has it again the next time", async ({ page }) => {
  await openDocument(page, "&leaves=yes");
  await page.locator(".cm-content").first().click();
  await page.keyboard.press("Control+Shift+Enter");
  await expect(model(page)).toContainText("qwen4 Ollama, from your settings");
  await expect(model(page).getByRole("button", { name: "Change…" })).toBeFocused();
  await page.keyboard.press("Enter");
  await expect(field(page)).toBeFocused();
  await page.keyboard.type("claude opus");
  await expect(page.getByRole("option", { selected: true })).toHaveText("anthropic/claude-opus-5-6pi");
  // The level of thinking is the next stop, and Enter there takes both.
  await page.keyboard.press("Tab");
  await expect(page.getByRole("radio", { name: "As in pi’s Settings" })).toBeFocused();
  for (let level = 0; level < 5; level++) await page.keyboard.press("ArrowRight");
  await expect(page.getByRole("radio", { name: "high", exact: true })).toBeChecked();
  await page.keyboard.press("Enter");
  await expect(model(page)).toContainText("anthropic/claude-opus-5-6 · high pi, your choice for this document");
  await expect(model(page)).toContainText("Its prompts go to Anthropic, through pi.");
  await expect(model(page).getByRole("button", { name: "Change…" })).toBeFocused();
  await page.keyboard.press("Control+Enter");
  await expect(page.getByRole("tab", { name: "Flow" })).toHaveAttribute("aria-selected", "true");

  const again = page.getByRole("button", { name: "▶ Run Again" });
  await again.hover();
  await expect(again).toHaveAttribute("title", "With anthropic/claude-opus-5-6 · high · pi");
  await page.getByRole("button", { name: "Run With…" }).click();
  await expect(model(page)).toContainText("anthropic/claude-opus-5-6 · high");
  await expect(model(page)).not.toContainText("Its prompts go");
});

test("Escape goes back one thing at a time: the search, the list, the window", async ({ page }) => {
  await openDocument(page);
  await page.getByRole("button", { name: "Run With…" }).click();
  await page.getByRole("button", { name: "Change…" }).click();
  await expect(field(page)).toBeFocused();
  await page.keyboard.type("gpt");
  await page.keyboard.press("Escape");
  await expect(field(page)).toHaveValue("");
  await page.keyboard.press("Escape");
  await expect(field(page)).toHaveCount(0);
  await expect(model(page)).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(page.getByRole("dialog")).toHaveCount(0);
});

test("a name that isn't there is typed with the adapter that has it", async ({ page }) => {
  await openDocument(page);
  await page.getByRole("button", { name: "Run With…" }).click();
  await page.getByRole("button", { name: "Change…" }).click();
  await expect(field(page)).toBeFocused();
  await page.keyboard.type("gpt-9");
  await expect(page.getByRole("option").last()).toHaveText("gpt-9with OpenAI");
  await page.keyboard.press("Enter");
  await expect(field(page)).toBeVisible();
  await page.keyboard.press("ArrowUp");
  await page.keyboard.press("Enter");
  await expect(model(page)).toContainText("gpt-9 OpenAI, your choice for this document");
});

test("Enter in the search takes a model with that name, and not one of an adapter whose name has these letters", async ({
  page,
}) => {
  await openDocument(page);
  await page.getByRole("button", { name: "Run With…" }).click();
  await page.getByRole("button", { name: "Change…" }).click();
  await expect(field(page)).toBeFocused();
  await page.keyboard.type("llama");
  await expect(page.getByRole("option").filter({ hasText: "qwen4" })).toHaveCount(0);
  await expect(page.getByRole("option", { selected: true })).toHaveText("groq/llama-4-scoutpi");
  await page.keyboard.press("Enter");
  await expect(model(page)).toContainText("groq/llama-4-scout");
});

test("the Studio has a model of its own, also after the next start and in the smallest window", async ({ page }) => {
  await page.setViewportSize({ width: 960, height: 600 });
  await openDocument(page);
  await page.keyboard.press("Control+,");
  const own = pane(page, "Model");
  await expect(own).toContainText("As in Circuitry’s Settings (qwen4 · Ollama)");
  await own.getByRole("button", { name: "Change…" }).click();
  await expect(field(page)).toBeFocused();
  await page.keyboard.type("molmo");
  await expect(own.getByRole("option", { selected: true })).toContainText("molmo3:8b");
  await page.keyboard.press("Enter");
  await expect(own).toContainText("molmo3:8b Ollama");
  await openDocument(page);
  await page.keyboard.press("Control+Shift+Enter");
  await expect(model(page)).toContainText("molmo3:8b Ollama, from the Studio’s settings");
  await page.getByRole("button", { name: "Change…" }).click();
  await expect(field(page)).toBeFocused();
  await page.keyboard.type("opus");
  const dialog = page.getByRole("dialog", { name: "Run" });
  await expect(dialog.getByRole("button", { name: /^Use/ })).toBeInViewport({ ratio: 1 });
  await expect(dialog.getByRole("button", { name: "Run", exact: true })).toBeInViewport({ ratio: 1 });
});

test.describe("pictures", () => {
  // For a picture Playwright adds a style of its own, which the page's policy refuses.
  test.use({ bypassCSP: true });
  for (const theme of ["catppuccin-mocha", "gruvbox-light"]) {
    test(`The model of a run looks as designed in ${theme}`, async ({ page }) => {
      await openDocument(page, `&folder=pi&steps=2&leaves=yes&ollama=off&theme=${theme}`);
      await page.keyboard.press("Control+Shift+Enter");
      await expect(model(page)).toContainText("Its prompts go");
      await expect(page.getByRole("dialog")).toContainText("with electricity");
      await expect.soft(page).toHaveScreenshot(`run-model-${theme}.png`);
      await page.keyboard.press("Enter");
      await expect(page.getByRole("option").first()).toBeVisible();
      await page.keyboard.type("opus");
      await expect(page.getByRole("radio", { name: "high", exact: true })).toBeAttached();
      await expect.soft(page).toHaveScreenshot(`models-${theme}.png`);
    });
  }
});
