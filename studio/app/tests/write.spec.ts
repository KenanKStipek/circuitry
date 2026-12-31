import { expect, test, type Page } from "@playwright/test";
import { readFileSync } from "node:fs";
import { join } from "node:path";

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

async function open(page: Page, address = "") {
  await page.goto(`/?platform=linux${address}`);
  await page.waitForSelector("html[data-ready]");
  await page.evaluate(() => document.fonts.ready);
  await page.keyboard.press("Control+o");
  await expect(page.getByRole("heading", { level: 1 })).toHaveText("issue.yml");
  await expect(page.getByRole("treeitem", { name: "review" })).toBeVisible();
}

/** Makes the mistake of the design's picture, whose answer is recorded. */
async function misspell(page: Page) {
  await page.locator(".tree-row", { hasText: "follow_up" }).click();
  await misspellHere(page);
}
async function misspellHere(page: Page) {
  await page.locator(".cm-line", { hasText: "max_iterations: 3" }).click();
  await page.keyboard.press("End");
  for (let letter = 0; letter < "ions: 3".length; letter++) await page.keyboard.press("Backspace");
  await page.keyboard.type("oins: 3");
}

test.describe("pictures", () => {
  // As in studio.spec.ts: for a picture Playwright adds a style, which the page's policy refuses.
  test.use({ bypassCSP: true, viewport: { width: 1720, height: 870 } });

  for (const theme of ["catppuccin-mocha", "gruvbox-light"]) {
    test(`looks as designed in ${theme}`, async ({ page }) => {
      await open(page, `&theme=${theme}`);
      await misspell(page);
      await page.getByRole("treeitem", { name: "review" }).click();
      await expect(page.locator(".problem-box")).toBeVisible();
      await expect.soft(page).toHaveScreenshot(`write-issue-${theme}.png`);
    });
  }
});

test("a problem is told under its line after a pause, and the key for it goes there", async ({ page }) => {
  await open(page);
  await misspell(page);
  const box = page.locator(".problem-box");
  await expect(box).toHaveText(/^✗unknown key 'max_iteratoins'.*did you mean 'max_iterations'\?/);
  await expect(page.getByRole("button", { name: "✗ 1 Problem" })).toBeVisible();
  // All of it can be read, also beside longer lines and when these are scrolled.
  const editor = page.locator(".text-editor .cm-scroller");
  for (const left of [0, 1000]) {
    await editor.evaluate((element, left) => element.scrollTo({ left }), left);
    const [inside, around] = [(await box.boundingBox())!, (await editor.boundingBox())!];
    expect(inside.x).toBeGreaterThan(around.x);
    expect(inside.x + inside.width).toBeLessThanOrEqual(around.x + around.width);
  }
  // The numbers stay beside their lines below it.
  const top = async (words: string, of: string) => (await page.locator(of, { hasText: words }).first().boundingBox())!.y;
  expect(
    Math.abs((await top("max_effects: 4", ".cm-line")) - (await top("39", ".cm-lineNumbers .cm-gutterElement"))),
  ).toBeLessThan(2);
  await page.getByRole("treeitem", { name: "goal" }).click();
  await page.keyboard.press("F8");
  await expect(page.locator("[data-step][aria-pressed=true]")).toHaveAttribute("data-step", "effects[1].then[1]");
  await expect(text(page)).toBeFocused();
});

test("words that are typed change nothing in the outline and the drawing", async ({ page }) => {
  await open(page);
  await page.locator(".cm-line", { hasText: "Patch this." }).click();
  await page.keyboard.press("End");
  await page.evaluate(() => {
    const seen = new MutationObserver((changes) => (document.documentElement.dataset.changes = String(changes.length)));
    for (const place of document.querySelectorAll("[aria-label=Document], [aria-label=Flow]"))
      seen.observe(place, { subtree: true, childList: true, attributes: true, characterData: true });
  });
  await page.keyboard.type(" Keep it short.");
  await page.waitForTimeout(1500);
  expect(await page.evaluate(() => document.documentElement.dataset.changes)).toBeUndefined();
  await page.getByRole("treeitem", { name: "goal" }).click();
  await expect.poll(() => page.evaluate(() => document.documentElement.dataset.changes)).toBeDefined();
});

test("a step that gets another name keeps its row", async ({ page }) => {
  await open(page);
  const row = page.locator(".tree-row", { hasText: "patch" });
  await row.evaluate((element) => element.setAttribute("data-seen", ""));
  await page.locator(".cm-line", { hasText: "name: patch" }).click();
  await page.keyboard.press("End");
  for (const _letter of "patch") await page.keyboard.press("Backspace");
  await page.keyboard.type("change");
  await expect(page.locator(".tree-row[data-seen]")).toContainText("change");
  await expect(page.locator('[data-step="effects[1].then[0].body[0]"]')).toContainText("change");
});

test("everything fits in the smallest window, with the files in a drawer", async ({ page }) => {
  await page.setViewportSize({ width: 960, height: 600 });
  await page.goto("/?platform=macos");
  await page.waitForSelector("html[data-ready]");
  await page.keyboard.press("Meta+o");
  const drawer = page.getByRole("dialog", { name: "Files" });
  await page.getByRole("button", { name: "Files", exact: true }).click();
  await drawer.locator(".tree-row", { hasText: "follow_up" }).click();
  await page.keyboard.press("Enter");
  await expect(drawer).toBeHidden();
  await expect(text(page)).toBeFocused();
  await expect(page.locator(".cm-line.step-line").first()).toContainText("type: reflector");
  await misspellHere(page);
  await expect(page.getByRole("button", { name: "✗ 1 Problem" })).toBeInViewport({ ratio: 1 });
  for (const name of ["Runs", "Compare"]) await expect(page.getByRole("tab", { name })).toBeInViewport({ ratio: 1 });
  for (const name of [/Help$/, /Save$/, /Fix the Problem$/, /Commands$/])
    await expect(page.getByRole("button", { name })).toBeInViewport({ ratio: 1 });
  await page.keyboard.press("Meta+b");
  await drawer.getByRole("treeitem", { name: "triage.yml" }).click();
  await expect(drawer).toBeHidden();
  await expect(page.getByRole("heading", { level: 1 })).toHaveText("triage.yml");
});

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

test("what a step did in the latest run is beside who reads it, as long as it is the same step", async ({ page }) => {
  await open(page);
  await page.getByRole("treeitem", { name: "review" }).click();
  const last = page.getByRole("region", { name: "Last run" });
  await expect(last).toContainText("3 passes · 21.1s");
  await expect(last).toContainText("13.4 kt · $0.05");
  await page.getByRole("treeitem", { name: "reply" }).click();
  // The run never came to it.
  await expect(last).toHaveCount(0);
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

// With 6.44.0 to 6.44.5 of @codemirror/view a key at the end of a line with a message below it took the
// line break after it, and joined the next line to this one. So package.json holds 6.43.15: a newer one
// is good when these tests pass with it.
test.describe("a key at the end of a line with something said below it adds only itself", () => {
  /** Makes something to say, and gives words of its line. */
  const SAID = {
    "a problem": async (page: Page) => {
      await misspell(page);
      return "max_iteratoins";
    },
    "a warning": async (page: Page) => {
      await page.locator(".cm-line", { hasText: "name: patch" }).click();
      await page.keyboard.press("End");
      for (const _letter of "patch") await page.keyboard.press("Backspace");
      await page.keyboard.type("change");
      return "template: |";
    },
    "a mark for what only cof can run": async (page: Page) => {
      await page.getByRole("treeitem", { name: "release.yml" }).click();
      return "web_fetch";
    },
    "a problem in the last line": async (page: Page) => {
      const file = join(import.meta.dirname, "../../crates/studio-core/tests/drawings/mistakes.yml");
      const text = readFileSync(file, "utf8").trimEnd();
      await page.evaluate((text) => window.studioDisk.set("mistakes.yml", text), text);
      await page.getByRole("treeitem", { name: "mistakes.yml" }).click();
      return text.split("\n").at(-1)!.trim();
    },
  };
  for (const [what, say] of Object.entries(SAID)) {
    for (const typed of ["s", " # keep"]) {
      test(`${what}, “${typed}”`, async ({ page }) => {
        await open(page);
        const line = page.locator(".cm-line:has(+ .problem-room)", { hasText: await say(page) });
        await line.click();
        const path = (await page.getByRole("heading", { level: 1 }).textContent())!;
        const saved = async () => {
          await page.keyboard.press("Control+s");
          await expect(page.getByText("main, edited")).toHaveCount(0);
          return (await onDisk(page, path))!.split("\n");
        };
        const before = await saved();
        const words = (await line.textContent())!;
        if (what.endsWith("last line")) expect(before.at(-1)).toBe(words);
        await page.keyboard.press("End");
        // Each key finds the page as the one before it left it.
        await page.keyboard.type(typed, { delay: 50 });
        const now = await saved();
        expect(now.filter((line, at) => line !== before[at])).toEqual([words + typed]);
        expect(now.length).toBe(before.length);
      });
    }
  }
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
  // The texts have the most of the window, and all of it is in sight.
  const box = (await difference.boundingBox())!;
  expect((await difference.locator(".difference-texts").boundingBox())!.height).toBeGreaterThan(box.height * 0.6);
  await expect(difference.getByRole("button", { name: "Not Now" })).toBeInViewport({ ratio: 1 });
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
  // What it held in the latest run is beside it.
  await expect(offered.getByRole("option", { name: "prime.patch.value" })).toContainText("import re import pytest");
  await page.keyboard.press("Escape");
  await page.locator(".cm-line", { hasText: "max_effects: 4" }).click();
  await page.keyboard.press("End");
  await page.keyboard.press("Enter");
  await page.keyboard.type("desc");
  await expect(offered.getByRole("option", { name: "description", exact: true })).toBeVisible();
  // For a moment a new list takes no Enter: it could be meant for the text.
  await page.waitForTimeout(150);
  await page.keyboard.press("Enter");
  await expect(text(page)).toContainText("description: ");
});

test("a step with a tool is written from nothing with what is offered", async ({ page }) => {
  // The core's tests check this text: there is nothing wrong with it.
  const step = readFileSync(join(import.meta.dirname, "../../crates/studio-core/tests/typed-step.yml"), "utf8");
  await open(page);
  await text(page).click();
  await page.keyboard.press("ControlOrMeta+a");
  await page.keyboard.press("Backspace");
  const offered = page.getByRole("listbox", { name: "Completions" });
  const selected = offered.getByRole("option", { selected: true });
  /** Takes the selected one, which has to be this. For a moment a new list takes no Enter. */
  const take = async (name: string) => {
    await expect(selected).toHaveAccessibleName(name);
    await page.waitForTimeout(150);
    await page.keyboard.press("Enter");
    await expect(offered).toHaveCount(0);
  };
  // The editor goes further in by itself after a key without a value.
  await page.keyboard.type("effects:\n- type: tool\nname: new_row\nprov");
  await take("provider required");
  await page.keyboard.type("not");
  await take("notion only in cof");
  await page.keyboard.type("\nparams");
  await page.keyboard.press("Escape");
  await page.keyboard.type(":\nmo");
  await take("mode text");
  await page.keyboard.type("cr");
  await expect(selected).toHaveAccessibleDescription("Adds a row to a database.");
  await take("create_page");
  await page.keyboard.press("Enter");
  await page.keyboard.press("Control+Space");
  await expect(selected).toHaveAccessibleDescription("Which database to add the row to, by its id.");
  await take("parent_id required, or data_source_id · text");
  await page.keyboard.type('"{{{input.database}}}"');
  await page.keyboard.press("Escape");
  await page.keyboard.press("Enter");
  await page.keyboard.press("Control+Space");
  await take("properties required · mapping");
  await page.keyboard.type("\nName: {title: [{text: {content: Write the report}}]}");
  await page.keyboard.press("Control+s");
  await expect.poll(async () => (await onDisk(page))?.replace(/ +$/gm, "").trimEnd()).toBe(step.trimEnd());
});
