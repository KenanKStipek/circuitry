import { expect } from "@playwright/test";
import { pane, run, test } from "./run-page";

test("a document that needs more than a model is asked about before its first run, with the keys alone", async ({ page }) => {
  // The editor goes by the real system for its own keys, so the page has to be on the same one.
  await page.goto(`/?platform=${process.platform === "darwin" ? "macos" : "linux"}&needs=yes`);
  await page.waitForSelector("html[data-ready]");
  await page.keyboard.press("ControlOrMeta+o");
  await expect(page.getByRole("heading", { level: 1 })).toHaveText("issue.yml");
  await page.locator(".cm-line").first().click();
  await page.keyboard.press("ControlOrMeta+Enter");
  const dialog = page.getByRole("dialog");
  await expect(dialog).toContainText("It uses: shell, network");
  await expect(dialog.getByRole("button", { name: "Allow and Run" })).toBeInViewport({ ratio: 1 });
  await page.keyboard.press("Escape");
  await expect(dialog).toHaveCount(0);
  await expect(page.getByRole("textbox", { name: "issue.yml" })).toBeFocused();
  await expect(page.getByRole("tab", { name: "Write" })).toHaveAttribute("aria-selected", "true");

  await page.keyboard.press("ControlOrMeta+Enter");
  await expect(dialog.getByRole("textbox", { name: "issue" })).toBeFocused();
  await page.keyboard.type("90m is read as 90 seconds");
  await page.keyboard.press("ControlOrMeta+Enter");
  await expect(page.getByRole("banner")).toContainText("Running");
});

test("in the window before a run the keys of the menu run it, once", async ({ page }) => {
  await page.goto("/?platform=linux&menu=first");
  await page.waitForSelector("html[data-ready]");
  await page.keyboard.press("Control+o");
  await expect(page.getByRole("heading", { level: 1 })).toHaveText("issue.yml");
  await page.keyboard.press("Control+Enter");
  const dialog = page.getByRole("dialog");
  await expect(dialog.getByRole("textbox", { name: "issue" })).toBeFocused();
  await page.keyboard.type("90m is read as 90 seconds");
  await page.keyboard.press("Control+Enter");
  await expect(page.getByRole("banner")).toContainText("Running");
  await expect(dialog).toHaveCount(0);
});

test("Enter in a field of one line goes on to the button, and Shift+Enter begins another line", async ({ page }) => {
  await page.goto("/?platform=linux");
  await page.waitForSelector("html[data-ready]");
  await page.keyboard.press("Control+o");
  await expect(page.getByRole("heading", { level: 1 })).toHaveText("issue.yml");
  await page.keyboard.press("Control+Enter");
  const dialog = page.getByRole("dialog");
  const issue = dialog.getByRole("textbox", { name: "issue" });
  await expect(issue).toBeFocused();
  await page.keyboard.type("typed");
  await page.keyboard.press("Enter");
  await expect(dialog.getByRole("button", { name: "Run" })).toBeFocused();
  await expect(issue).toHaveValue("typed");
  const height = (await issue.boundingBox())!.height;
  await issue.focus();
  await page.keyboard.press("End");
  await page.keyboard.press("Shift+Enter");
  await page.keyboard.type("more");
  await page.keyboard.press("Enter");
  await expect(issue).toHaveValue("typed\nmore\n");
  expect((await issue.boundingBox())!.height).toBeGreaterThan(3 * height);
});

test("a question about electricity waits for the one before the run, and nothing is on top of it", async ({ page }) => {
  await page.goto("/?platform=linux&needs=yes&electricity=older&looks=3000");
  await page.waitForSelector("html[data-ready]");
  await page.keyboard.press("Control+o");
  await expect(page.getByRole("heading", { level: 1 })).toHaveText("issue.yml");
  await page.keyboard.press("Control+Enter");
  const dialog = page.getByRole("dialog");
  await expect(dialog).toContainText("issue.yml with electricity 0.3.0");
  await expect(page.getByText("older than the Studio’s 0.4.0")).toBeVisible();
  await expect(dialog).toHaveCount(1);
  await dialog.getByRole("textbox", { name: "issue" }).fill("90m is read as 90 seconds");
  await dialog.getByRole("button", { name: "Allow and Run" }).click();

  await expect(page.getByRole("dialog", { name: "Replace the Older electricity?" })).toBeVisible();
  await expect(dialog).toHaveCount(1);
  await expect(dialog.getByRole("button", { name: "Keep 0.3.0" })).toBeFocused();
  await page.keyboard.press("Enter");
  await expect(dialog).toHaveCount(0);
  await expect(page.getByRole("banner")).toContainText("Running");
  await page.getByRole("button", { name: "■ Stop" }).click();
  await expect(page.getByRole("banner")).toContainText("Stopped");
});

test("fifty needs and a very long name leave what the document uses and the buttons in sight", async ({ page }) => {
  for (const [needs, height] of [
    ["many", 700],
    ["long", 600],
  ] as const) {
    await page.setViewportSize({ width: 960, height });
    await page.goto(`/?platform=linux&needs=${needs}`);
    await page.waitForSelector("html[data-ready]");
    await page.keyboard.press("Control+o");
    await expect(page.getByRole("heading", { level: 1 })).toHaveText("issue.yml");
    await page.keyboard.press("Control+Enter");
    const dialog = page.getByRole("dialog");
    await expect(dialog.getByText("It uses: shell, network")).toBeInViewport({ ratio: 1 });
    await expect(dialog.getByRole("button", { name: "Allow and Run" })).toBeInViewport({ ratio: 1 });
    await expect(dialog.getByRole("button", { name: "Cancel" })).toBeInViewport({ ratio: 1 });
    const body = dialog.getByRole("group", { name: "Before it runs" });
    // It begins at its beginning, and nothing is wider than it.
    expect(await body.evaluate((it) => [it.scrollTop, it.scrollWidth - it.clientWidth])).toEqual([0, 0]);
    if (needs === "many") expect(await body.evaluate((it) => it.scrollHeight > it.clientHeight)).toBe(true);
    await body.evaluate((it) => it.scrollTo(0, it.scrollHeight));
    if (needs === "long") {
      // The name is in the refusal, too.
      await dialog.getByRole("button", { name: "Allow and Run" }).click();
      await expect(dialog.getByRole("alert")).toContainText("Nobody has allowed it yet to use hub:part/");
      await expect(dialog.getByRole("button", { name: "Allow and Run" })).toBeInViewport({ ratio: 1 });
    }
    await expect(dialog.getByText("It uses: shell, network")).toBeInViewport({ ratio: 1 });
  }
});

test("a run that electricity can't make is offered to cof, with the reason", async ({ page }) => {
  await page.goto("/?platform=linux&unsupported=yes");
  await page.waitForSelector("html[data-ready]");
  await page.keyboard.press("Control+o");
  await expect(page.getByRole("heading", { level: 1 })).toHaveText("issue.yml");
  await page.keyboard.press("Control+Enter");
  const dialog = page.getByRole("dialog");
  const why = "This one runs with cof. electricity doesn’t have these tools yet: pdf_extract, python_eval.";
  await expect(dialog).toHaveAccessibleDescription(why);
  await expect(dialog.getByText("extracted, appendix")).toBeHidden();
  await dialog.getByText("Which steps use them").click();
  await expect(dialog.getByText("extracted, appendix")).toBeVisible();
  await page.getByRole("button", { name: "Run with cof" }).click();
  await expect(page.getByRole("banner")).toContainText("Running");
});

test("a used document that needs cof is named with its steps, and the sentence stays as short", async ({ page }) => {
  await page.goto("/?platform=linux&unsupported=used");
  await page.waitForSelector("html[data-ready]");
  await page.keyboard.press("Control+o");
  await expect(page.getByRole("heading", { level: 1 })).toHaveText("issue.yml");
  await page.keyboard.press("Control+Enter");
  const dialog = page.getByRole("dialog");
  const why = "This one runs with cof. electricity doesn’t have this tool yet: pdf_extract.";
  await expect(dialog).toHaveAccessibleDescription(why);
  await dialog.getByText("Which steps use it").click();
  await expect(dialog.getByRole("definition").filter({ hasText: "parts/read.yml: extracted" })).toBeInViewport({ ratio: 1 });
  expect(await dialog.evaluate((it) => it.scrollWidth - it.clientWidth)).toBe(0);
  await expect(page.getByRole("button", { name: "Run with cof" })).toBeEnabled();
});

test("without a cof that is said first, with the command that installs it", async ({ page }) => {
  await page.goto("/?platform=linux&unsupported=many&cof=none");
  await page.waitForSelector("html[data-ready]");
  await page.keyboard.press("Control+o");
  await expect(page.getByRole("heading", { level: 1 })).toHaveText("issue.yml");
  await page.keyboard.press("Control+Enter");
  const dialog = page.getByRole("dialog");
  await expect(dialog).toHaveAccessibleDescription("▲ cof isn’t installed here, and this one needs it.");
  await expect(dialog.getByText("curl -fsSL https://circuitry.studio/install.sh | sh")).toBeInViewport({ ratio: 1 });
  await expect(dialog.getByRole("button", { name: "Run with cof" })).toBeDisabled();
  expect(await dialog.evaluate((it) => it.scrollWidth - it.clientWidth)).toBe(0);
});

test("the runs are opened and dismissed with the keys, and a document that was open is there again", async ({ page }) => {
  await run(page, 20_000);
  await page.keyboard.press("1");
  await page.getByRole("treeitem", { name: "triage.yml" }).click();
  await expect(page.getByRole("heading", { level: 1 })).toHaveText("triage.yml");
  await page.keyboard.press("0");
  const runs = page.getByRole("listbox", { name: "Runs" });
  await expect(runs.getByRole("group", { name: "Running" })).toContainText("parse_duration");
  await expect(runs.getByRole("group", { name: "Running" })).toContainText("triage");
  await expect(runs).toBeFocused();
  await page.keyboard.press("ArrowDown");
  const finished = runs.getByRole("group", { name: "Finished" }).getByRole("option");
  const count = await finished.count();
  await expect(finished.first()).toHaveAttribute("aria-selected", "true");
  await page.keyboard.press("x");
  await expect(finished).toHaveCount(count - 1);
  await page.keyboard.press("Enter");
  await expect(page.getByRole("tab", { name: "Flow" })).toHaveAttribute("aria-selected", "true");
  await expect(page.getByRole("banner")).toContainText("Two chapters");

  await page.keyboard.press("0");
  await pane(page, "Documents")
    .getByRole("button", { name: /triage.yml.*parse-duration/ })
    .click();
  await expect(page.getByRole("heading", { level: 1 })).toHaveText("triage.yml");
});

test("a document with an error is said to have one before the run, and the run says why it was refused", async ({ page }) => {
  await page.goto("/?platform=linux&refused=yes");
  await page.waitForSelector("html[data-ready]");
  await page.keyboard.press("Control+o");
  await expect(page.getByRole("heading", { level: 1 })).toHaveText("issue.yml");
  await page.keyboard.press("Control+Enter");
  const dialog = page.getByRole("dialog");
  await dialog.getByRole("button", { name: "Show It in Write" }).click();
  await expect(dialog).toBeHidden();
  await expect(page.getByRole("tab", { name: "Write" })).toHaveAttribute("aria-selected", "true");
  await expect(page.locator(".cm-editor .cm-content")).toBeFocused();
  await expect(page.getByRole("treeitem", { name: /^goal/ })).toHaveAttribute("aria-selected", "true");
  await page.keyboard.press("Control+Enter");
  await expect(dialog.getByText(/The document has an error: .*'promt'/)).toBeInViewport({ ratio: 1 });
  await dialog.getByRole("button", { name: "Run", exact: true }).click();
  const why = page.getByRole("region", { name: "Why it failed" });
  await expect(why).toContainText("did you mean 'prompt'?");
  await expect(why).toBeInViewport({ ratio: 1 });
  await page.keyboard.press("0");
  const line = page.getByRole("option", { selected: true });
  await expect(line).toContainText("did you mean 'prompt'?");
});
