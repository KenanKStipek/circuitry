import { expect, test, type Page } from "@playwright/test";

const problems: string[] = [];
test.beforeEach(({ page }) => {
  problems.length = 0;
  page.on("pageerror", (error) => problems.push(error.message));
  page.on("console", (message) => {
    if (message.type() === "error" || message.type() === "warning") problems.push(message.text());
  });
});
test.afterEach(() => expect(problems).toEqual([]));

async function open(page: Page, address = "") {
  await page.goto(`/?platform=linux${address}`);
  await page.waitForSelector("html[data-ready]");
  await page.evaluate(() => document.fonts.ready);
  await page.keyboard.press("Control+,");
  await expect(page.getByRole("heading", { level: 1 })).toHaveText("Settings");
}

/** Writes a theme's file as an editor would. */
const write = (page: Page, name: string, text: string) =>
  page.evaluate(([name, text]) => void window.studioThemes.set(name!, text!), [name, text]);
const file = (page: Page, name: string) => page.evaluate((name) => window.studioThemes.get(name), name);
/** The color that a role has in the whole window. */
const color = (page: Page, role: string) =>
  page.evaluate((role) => document.documentElement.style.getPropertyValue(`--c-${role}`), role);
const field = (page: Page, name: string) => page.getByRole("textbox", { name, exact: true });
const row = (page: Page, name: string) => page.locator(".role-row", { has: field(page, name) });
const dialog = (page: Page, name: string) => page.getByRole("dialog", { name });

/** Uses a theme from the list. */
async function use(page: Page, name: string) {
  await page.getByRole("option", { name }).first().click();
  await expect(page.getByRole("heading", { name: "Colors" })).toHaveText(`Colors · ${name}`);
}

async function makeYourOwn(page: Page, name: string) {
  await page.getByRole("button", { name: "Make Your Own…" }).click();
  await dialog(page, "Make Your Own Theme").getByLabel("Name").fill(name);
  await page.keyboard.press("Enter");
  await expect(page.getByRole("option", { name })).toHaveAttribute("aria-selected", "true");
}

test.describe("pictures", () => {
  // As in studio.spec.ts: for a picture Playwright adds a style, which the page's policy refuses.
  test.use({ bypassCSP: true, viewport: { width: 1720, height: 870 } });

  for (const theme of ["catppuccin-mocha", "gruvbox-light"])
    test(`a theme of one's own looks as designed in ${theme}`, async ({ page }) => {
      await open(page, `&theme=${theme}`);
      await write(page, "bad", 'base = "nord"\n\n[colors]\naccnt = "#ffffff"\n');
      await expect(page.getByText('there is no role "accnt"')).toBeVisible();
      await makeYourOwn(page, "ink");
      await field(page, "Reports").fill("#ff8800");
      await expect(row(page, "Border in focus")).toBeVisible();
      await expect.soft(page).toHaveScreenshot(`own-theme-${theme}.png`);
    });
});

test("a theme is made from the one in use, changed, and saved as osi reads it", async ({ page }) => {
  await open(page, "&theme=nord");
  await makeYourOwn(page, "ink");
  expect(await file(page, "ink")).toBe('base = "nord"\n\n[colors]\n');

  // The whole window shows it at once, and what follows goes along.
  await expect(row(page, "Labels")).toContainText("follows Text");
  await field(page, "Text").fill("#ffffff");
  await expect.poll(() => color(page, "text")).toBe("#ffffff");
  await expect.poll(() => color(page, "fg-muted")).toBe("#cfcfcf");
  // Until it has a color of its own; and it can be let go again.
  await field(page, "Labels").fill("#aabbcc");
  await field(page, "Text").fill("#eeeeee");
  await expect.poll(() => color(page, "text")).toBe("#eeeeee");
  expect(await color(page, "fg-muted")).toBe("#aabbcc");
  await page.getByRole("button", { name: "Follow Text Again" }).first().click();
  await expect.poll(() => color(page, "fg-muted")).toBe("#c1c1c1");

  expect(await file(page, "ink")).not.toContain("#eeeeee");
  await page.keyboard.press("Control+s");
  await expect.poll(() => file(page, "ink")).toBe('base = "nord"\n\n[colors]\ntext = "#eeeeee"\n');
  await expect(page.getByRole("button", { name: "Save", exact: true })).toBeDisabled();
});

test("a color is picked with the mouse while the window shows it", async ({ page }) => {
  await open(page);
  await makeYourOwn(page, "ink");
  await page.getByRole("button", { name: "Pick a color: Background" }).click();
  const area = page.locator(".color-area");
  await expect(area).toBeVisible();
  const box = (await area.boundingBox())!;
  await page.mouse.move(box.x + 20, box.y + 20);
  await page.mouse.down();
  await page.mouse.move(box.x + 4, box.y + 6, { steps: 6 });
  // Not only when the mouse button comes up.
  await expect.poll(() => page.evaluate(() => document.documentElement.style.colorScheme)).toBe("light");
  await page.mouse.up();
  const picked = await field(page, "Background").inputValue();
  expect(await color(page, "background")).toBe(picked);
  await page.keyboard.press("Escape");
  await expect(area).toBeHidden();
  await page.getByRole("button", { name: "Discard the Changes" }).click();
  await expect.poll(() => color(page, "background")).toBe("#1e1e2e");
});

test("a color that is hard to read says so, with the nearest one that isn't", async ({ page }) => {
  await open(page);
  await makeYourOwn(page, "ink");
  const labels = row(page, "Labels");
  await expect(labels).not.toContainText("Hard to read");
  await field(page, "Labels").fill("#555577");
  await expect(labels).toContainText(/Hard to read on .*: [12]\.\d, and it needs 4\.5/);
  await labels.getByRole("button", { name: /^Use/ }).click();
  await expect(labels).not.toContainText("Hard to read");
  expect(await color(page, "fg-muted")).not.toBe("#555577");
});

test("a theme written by hand can be picked, and changes when its file does", async ({ page }) => {
  await open(page);
  await write(page, "my paper", 'base = "gruvbox-light"\n');
  await use(page, "my paper");
  await expect.poll(() => color(page, "background")).toBe("#fbf1c7");
  await write(page, "my paper", 'base = "gruvbox-light"\n[colors]\nbackground = "#ffffff"\n');
  await expect.poll(() => color(page, "background")).toBe("#ffffff");
  // A mistake is told with its place, and the window stays as it was.
  await write(page, "my paper", 'base = "gruvbox-light"\n[colors]\nbackgrund = "#000000"\n');
  const mistakes = page.getByRole("region", { name: "Files With a Mistake" });
  await expect(mistakes).toContainText("~/.config/circuitry/themes/my paper.toml:3");
  await expect(mistakes).toContainText('there is no role "backgrund"');
  expect(await color(page, "background")).toBe("#ffffff");
});

test("what somebody changed in the file meanwhile isn't lost", async ({ page }) => {
  await open(page);
  await makeYourOwn(page, "ink");
  await field(page, "Text").fill("#ffffff");
  const theirs = 'base = "dracula"\n';
  await write(page, "ink", theirs);
  const bar = page.getByRole("alert").filter({ hasText: "was changed by another program" });
  await expect(bar).toBeVisible();
  await page.keyboard.press("Control+s");
  await expect(bar).toBeVisible();
  expect(await file(page, "ink")).toBe(theirs);
  await bar.getByRole("button", { name: "Keep Mine" }).click();
  await expect.poll(() => file(page, "ink")).toBe('base = "catppuccin-mocha"\n\n[colors]\ntext = "#ffffff"\n');
  await expect(bar).toBeHidden();
});

test("comments in a file are only lost when one says so, and a copy leaves them", async ({ page }) => {
  await open(page);
  const mine = '# for the evening\nbase = "nord"\n';
  await write(page, "ink", mine);
  await use(page, "ink");
  await field(page, "Text").fill("#ffffff");
  await page.keyboard.press("Control+s");
  const question = dialog(page, "Save Without the Comments?");
  await expect(question).toBeVisible();
  expect(await file(page, "ink")).toBe(mine);
  await question.getByRole("button", { name: "Make a Copy…" }).click();
  await expect(dialog(page, "Make a Copy").getByLabel("Name")).toHaveValue("ink-copy");
  await page.keyboard.press("Enter");
  await expect(page.getByRole("option", { name: "ink-copy" })).toHaveAttribute("aria-selected", "true");
  expect(await file(page, "ink-copy")).toContain('text = "#ffffff"');
  expect(await file(page, "ink")).toBe(mine);

  await use(page, "ink");
  await field(page, "Text").fill("#eeeeee");
  await page.keyboard.press("Control+s");
  await question.getByRole("button", { name: "Save Anyway" }).click();
  await expect.poll(() => file(page, "ink")).toBe('base = "nord"\n\n[colors]\ntext = "#eeeeee"\n');
});

test("a copy gets a name of its own, which can be changed, and goes when one says so", async ({ page }) => {
  await open(page);
  await write(page, "ink", 'base = "nord"\n');
  await expect(page.getByRole("option", { name: "ink" })).toBeVisible();
  await page.getByRole("listbox", { name: "Themes" }).focus();
  await page.keyboard.press("ArrowRight");
  await page.keyboard.press("d");
  const copy = dialog(page, "Make a Copy");
  await expect(copy.getByLabel("Name")).toHaveValue("my-catppuccin-latte");
  await copy.getByLabel("Name").fill("Ink");
  await page.keyboard.press("Enter");
  await expect(copy.getByRole("alert")).toHaveText('there is a theme "ink", and not every system tells the two names apart');
  await copy.getByLabel("Name").fill("paper");
  await page.keyboard.press("Enter");
  // It is shown, but not used before one says so.
  await expect(page.getByRole("option", { name: "paper" })).toHaveAttribute("aria-selected", "false");
  await expect.poll(() => color(page, "background")).toBe("#eff1f5");
  await use(page, "paper");

  await page.getByRole("button", { name: "Rename…" }).click();
  await dialog(page, "Rename the Theme").getByLabel("Name").fill("sheet");
  await page.keyboard.press("Enter");
  await expect(page.getByRole("option", { name: "sheet" })).toHaveAttribute("aria-selected", "true");
  await expect(page.getByRole("option", { name: "paper" })).toHaveCount(0);

  await page.getByRole("button", { name: "Delete…" }).click();
  const question = dialog(page, "Delete the Theme?");
  await question.getByRole("button", { name: "Cancel" }).click();
  await expect(question).toHaveCount(0);
  await expect(page.getByRole("option", { name: "sheet" })).toBeVisible();
  await page.getByRole("button", { name: "Delete…" }).click();
  await question.getByRole("button", { name: "Delete" }).click();
  await expect(page.getByRole("option", { name: "sheet" })).toHaveCount(0);
  // What it started from takes its place.
  await expect(page.getByRole("option", { name: "Catppuccin Latte" })).toHaveAttribute("aria-selected", "true");
});

test("one is asked before a theme of one's own is made while another one has changes", async ({ page }) => {
  await open(page, "&theme=nord");
  // A copy of a theme that isn't in use is only shown.
  await page.getByRole("listbox", { name: "Themes" }).focus();
  await page.keyboard.press("ArrowRight");
  await page.keyboard.press("d");
  await dialog(page, "Make a Copy").getByLabel("Name").fill("paper");
  await page.keyboard.press("Enter");
  await expect(page.getByRole("option", { name: "paper" })).toHaveAttribute("aria-selected", "false");
  await field(page, "Text").fill("#ffffff");

  const makeOwn = page.getByRole("button", { name: "Make Your Own…" });
  const question = dialog(page, "Save Your Changes?");
  await makeOwn.click();
  await expect(question).toContainText("paper has changes that aren’t saved.");
  await question.getByRole("button", { name: "Cancel" }).click();
  await expect(question).toHaveCount(0);
  expect(await color(page, "text")).toBe("#ffffff");

  await makeOwn.click();
  await question.getByRole("button", { name: "Save", exact: true }).click();
  await dialog(page, "Make Your Own Theme").getByLabel("Name").fill("ink");
  await page.keyboard.press("Enter");
  await expect(page.getByRole("option", { name: "ink" })).toHaveAttribute("aria-selected", "true");
  expect(await file(page, "ink")).toBe('base = "nord"\n\n[colors]\n');
  await field(page, "Text").fill("#eeeeee");
  await expect.poll(() => color(page, "text")).toBe("#eeeeee");
  expect(await file(page, "paper")).toContain('text = "#ffffff"');
});

test("a theme that is being changed stays on show when the system turns light", async ({ page }) => {
  await page.emulateMedia({ colorScheme: "dark" });
  await open(page, "&theme=nord");
  await page.getByRole("button", { name: /Follow the System/ }).click();
  await makeYourOwn(page, "ink");
  // It is in use, and no longer only shown as the new one.
  await page.keyboard.press("0");
  await page.keyboard.press("Control+,");
  await field(page, "Text").fill("#ffffff");
  await page.emulateMedia({ colorScheme: "light" });
  await expect(page.getByText("The system is light")).toBeVisible();
  await expect(page.getByRole("heading", { name: "Colors" })).toHaveText("Colors · ink, edited");
  await field(page, "Labels").fill("#aabbcc");
  await page.keyboard.press("Control+s");
  await expect.poll(() => file(page, "ink")).toBe('base = "nord"\n\n[colors]\ntext = "#ffffff"\nfg_muted = "#aabbcc"\n');
  await expect(page.getByRole("heading", { name: "Colors" })).toHaveText("Colors · ink");
  // Once it is left, the window follows the system.
  await page.getByRole("listbox", { name: "Themes" }).focus();
  await page.keyboard.press("Escape");
  await expect.poll(() => color(page, "background")).toBe("#eff1f5");
});

test("one is asked before changes to a theme are left", async ({ page }) => {
  await open(page);
  await makeYourOwn(page, "ink");
  await field(page, "Text").fill("#ffffff");
  await page.getByRole("option", { name: "Nord" }).click();
  const question = dialog(page, "Save Your Changes?");
  await expect(question).toContainText("ink has changes that aren’t saved.");
  await question.getByRole("button", { name: "Cancel" }).click();
  await expect(question).toHaveCount(0);
  expect(await color(page, "text")).toBe("#ffffff");
  await page.keyboard.press("Escape");
  await question.getByRole("button", { name: "Save", exact: true }).click();
  await expect(page.getByRole("heading", { level: 1 })).toHaveText("Runs");
  expect(await file(page, "ink")).toContain('text = "#ffffff"');
  expect(await color(page, "text")).toBe("#ffffff");
});
