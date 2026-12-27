import { expect, test, type Page } from "@playwright/test";

declare global {
  interface Window {
    /** The stand-in's files: a test changes them as another program would. */
    studioDisk: Map<string, string>;
  }
}

const problems: string[] = [];
test.beforeEach(({ page }) => {
  problems.length = 0;
  page.on("pageerror", (error) => problems.push(error.message));
  page.on("console", (message) => {
    if (message.type() === "error" || message.type() === "warning") problems.push(message.text());
  });
});
test.afterEach(() => expect(problems).toEqual([]));

async function open(page: Page) {
  await page.goto("/?platform=linux");
  await page.waitForSelector("html[data-ready]");
  await page.keyboard.press("Control+o");
  await expect(page.getByRole("heading", { level: 1 })).toHaveText("issue.yml");
  await expect(page.getByRole("treeitem", { name: "review" })).toBeVisible();
}

const text = (page: Page) => page.getByRole("textbox", { name: "issue.yml" });
const onDisk = (page: Page, path = "issue.yml") => page.evaluate((path) => window.studioDisk.get(path), path);
const writeOnDisk = (page: Page, change: string) =>
  page.evaluate((change) => window.studioDisk.set("issue.yml", change + window.studioDisk.get("issue.yml")!), change);

test("a step that is selected in the outline, the text or the drawing is selected in all three", async ({ page }) => {
  await open(page);
  const inOutline = (name: string) =>
    page.getByRole("treeitem", { name, exact: false }).and(page.locator("[aria-selected=true]"));
  const inDrawing = page.locator("[data-step][aria-pressed=true]");
  await page.getByRole("treeitem", { name: "review" }).click();
  await expect(inDrawing).toHaveAttribute("data-step", "effects[1].then[0].body[1]");
  await expect(page.locator(".cm-line.step-line").first()).toContainText("type: prompt");
  await page.locator('[data-step="effects[0]"]').click();
  await expect(inOutline("goal")).toHaveCount(1);
  await expect(page.locator(".cm-line.step-line")).toHaveCount(3);
  await page.locator(".cm-line", { hasText: "name: patch" }).click();
  await expect(inDrawing).toHaveAttribute("data-step", "effects[1].then[0].body[0]");
  await page.getByRole("button", { name: "prime.fix.prev.review.value" }).click();
  await expect(inDrawing).toHaveAttribute("data-step", "effects[1].then[0].body[1]");
});

test("saves what is typed, and only then", async ({ page }) => {
  await open(page);
  await text(page).click();
  await page.keyboard.press("ControlOrMeta+Home");
  await page.keyboard.type("# mine\n");
  await expect(page.getByText("main, edited")).toBeVisible();
  expect(await onDisk(page)).not.toContain("# mine");
  await page.keyboard.press("Control+s");
  await expect(page.getByText("main, edited")).toHaveCount(0);
  expect(await onDisk(page)).toMatch(/^# mine\n# issue\.yml/);
});

test("a file that another program changes is read again, or asked about when it has changes here", async ({ page }) => {
  await open(page);
  await writeOnDisk(page, "# theirs\n");
  await expect(text(page)).toContainText("# theirs", { timeout: 5000 });
  await text(page).click();
  await page.keyboard.press("ControlOrMeta+Home");
  await page.keyboard.type("# mine\n");
  await writeOnDisk(page, "# theirs again\n");
  const bar = page.getByRole("alert").filter({ hasText: "was changed by another program" });
  await expect(bar).toBeVisible({ timeout: 5000 });
  await page.keyboard.press("Control+s");
  await expect(bar).toBeVisible();
  expect(await onDisk(page)).not.toContain("# mine");
  await bar.getByRole("button", { name: "Show the Difference" }).click();
  const difference = page.getByRole("dialog", { name: /The Difference/ });
  await expect(difference.getByRole("textbox", { name: "On the disk" })).toContainText("# theirs again");
  await expect(difference.getByRole("textbox", { name: "Yours" })).toContainText("# mine");
  await difference.getByRole("button", { name: "Keep Mine" }).click();
  await expect(bar).toHaveCount(0);
  await expect.poll(() => onDisk(page)).toMatch(/^# mine\n# theirs\n/);
});

test("asks before a file with changes is closed", async ({ page }) => {
  await open(page);
  await page.getByRole("treeitem", { name: "triage.yml" }).click();
  await expect(page.getByRole("heading", { level: 1 })).toHaveText("triage.yml");
  await page.keyboard.press("ControlOrMeta+Home");
  await page.locator(".cm-content").click();
  await page.keyboard.type("x");
  await page.getByRole("button", { name: "Close triage.yml" }).click();
  const asked = page.getByRole("dialog", { name: "Save Your Changes?" });
  await asked.getByRole("button", { name: "Cancel" }).click();
  await expect(page.getByRole("heading", { level: 1 })).toHaveText("triage.yml");
  await page.getByRole("button", { name: "Close triage.yml" }).click();
  await asked.getByRole("button", { name: "Don’t Save" }).click();
  await expect(page.getByRole("heading", { level: 1 })).toHaveText("issue.yml");
});

test("makes a new document from an example", async ({ page }) => {
  await open(page);
  await page.getByRole("button", { name: "New Document…" }).click();
  const dialog = page.getByRole("dialog", { name: "New Document" });
  await dialog.getByRole("textbox", { name: "Name" }).fill("issue.yml");
  await dialog.getByRole("button", { name: "Create" }).click();
  await expect(dialog.getByRole("alert")).toContainText("already");
  await dialog.getByRole("textbox", { name: "Name" }).fill("mine");
  await dialog.getByRole("radio", { name: /^loop/ }).check();
  await dialog.getByRole("button", { name: "Create" }).click();
  await expect(page.getByRole("heading", { level: 1 })).toHaveText("mine.yml");
  await expect(page.getByRole("treeitem", { name: "mine.yml" })).toBeVisible();
});

test("offers the paths and the keys that fit", async ({ page }) => {
  await open(page);
  await page.locator(".cm-line", { hasText: "{{prime.patch.value}}" }).click();
  await page.keyboard.press("End");
  await page.keyboard.press("Enter");
  await page.keyboard.type("{{pri");
  const offered = page.getByRole("listbox", { name: "Completions" });
  await expect(offered.getByRole("option", { name: "prime.patch.value" })).toBeVisible();
  await page.keyboard.press("Escape");
  await page.locator(".cm-line", { hasText: "max_effects: 4" }).click();
  await page.keyboard.press("End");
  await page.keyboard.press("Enter");
  await page.keyboard.type("desc");
  await expect(offered.getByRole("option", { name: "description", exact: true })).toBeVisible();
  await page.keyboard.press("Enter");
  await expect(text(page)).toContainText("description: ");
});
