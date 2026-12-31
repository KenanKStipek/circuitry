import { expect, type Page } from "@playwright/test";
import { pane, run, test } from "./run-page";

const MAIN = `effects:
  - {type: prompt, name: draft, template: {file: prompts/draft.md}}
  - {type: use, name: greet, path: parts/greet.yml}
`;
const FILES: Record<string, string> = {
  "main.yml": MAIN,
  "prompts/draft.md": "Draft it.\n",
  "parts/greet.yml": "effects:\n  - {type: prompt, name: hello, template: {file: hello.md}}\n",
  "parts/hello.md": "Say hello.\n",
};
const onDisk = (page: Page, path: string) => page.evaluate((path) => window.studioDisk.get(path), path);
const writeOnDisk = (page: Page, path: string, text: string) =>
  page.evaluate(([path, text]) => void window.studioDisk.set(path!, text!), [path, text]);
const heading = (page: Page) => page.getByRole("heading", { level: 1 });

/** The folder with a document that uses other files. */
async function open(page: Page, main = MAIN) {
  await page.goto("/?platform=linux&speed=100");
  await page.waitForSelector("html[data-ready]");
  await page.keyboard.press("Control+o");
  await expect(heading(page)).toHaveText("issue.yml");
  for (const [path, text] of Object.entries({ ...FILES, "main.yml": main })) await writeOnDisk(page, path, text);
  for (const folder of ["parts", "prompts"]) await page.getByRole("treeitem", { name: folder, exact: true }).click();
  await expect(page.getByRole("treeitem", { name: "draft.md" })).toBeVisible();
}
const openFile = async (page: Page, path: string) => {
  await page.getByRole("treeitem", { name: path.split("/").at(-1)!, exact: true }).click();
  await expect(heading(page)).toHaveText(path);
};
/** Types a word at the beginning of a file, and leaves it like that. */
async function change(page: Page, path: string, word = "# mine\n") {
  await openFile(page, path);
  await page.locator(".cm-content").click();
  await page.keyboard.press("ControlOrMeta+Home");
  await page.keyboard.type(word);
  await expect(page.locator(".cm-content")).toContainText(word.trim());
}

test("a run saves what it reads: its document, the prompts in files, and what the documents that it uses read", async ({
  page,
}) => {
  await open(page);
  for (const path of ["prompts/tone.md", "parts/hello.md", "prompts/draft.md", "parts/greet.yml", "main.yml"])
    await change(page, path);
  await page.getByRole("button", { name: "▶ Run" }).click();
  await expect(page.getByRole("tab", { name: "Flow" })).toHaveAttribute("aria-selected", "true");
  for (const [path, text] of Object.entries(FILES)) expect(await onDisk(page, path), path).toBe(`# mine\n${text}`);
  // Nothing in it reads this one.
  expect(await onDisk(page, "prompts/tone.md")).not.toContain("# mine");
  // What is saved can be undone, as ever.
  await page.keyboard.press("1");
  await expect(heading(page)).toHaveText("main.yml");
  await page.locator(".cm-content").click();
  await expect(async () => {
    await page.keyboard.press("ControlOrMeta+z");
    await expect(page.locator(".cm-content")).not.toContainText("# mine", { timeout: 100 });
  }).toPass();
});

test("a document that names other files since is saved before these, and what it names no more isn't", async ({ page }) => {
  await open(page);
  await change(page, "prompts/draft.md");
  await change(page, "prompts/tone.md");
  await openFile(page, "main.yml");
  await page.locator(".cm-line", { hasText: "draft.md" }).click();
  await page.keyboard.press("End");
  for (const _letter of "draft.md}}") await page.keyboard.press("Backspace");
  await page.keyboard.type("tone.md}}");
  await page.getByRole("button", { name: "▶ Run" }).click();
  await expect(page.getByRole("tab", { name: "Flow" })).toHaveAttribute("aria-selected", "true");
  expect(await onDisk(page, "prompts/tone.md")).toContain("# mine");
  expect(await onDisk(page, "prompts/draft.md")).toBe(FILES["prompts/draft.md"]);
});

test("a file that another program has changed isn't written over, and nothing runs", async ({ page }) => {
  await open(page);
  await change(page, "prompts/draft.md");
  await openFile(page, "main.yml");
  await writeOnDisk(page, "prompts/draft.md", "Theirs.\n");
  await page.getByRole("button", { name: "▶ Run" }).click();
  await expect(heading(page)).toHaveText("prompts/draft.md");
  await expect(page.getByRole("alert").filter({ hasText: "was changed by another program" })).toBeVisible();
  await expect(page.getByRole("tab", { name: "Write" })).toHaveAttribute("aria-selected", "true");
  await expect(page.getByRole("banner")).not.toContainText("Running");
  expect(await onDisk(page, "prompts/draft.md")).toBe("Theirs.\n");
});

test("a file that the run may read is named before it, for only the run knows", async ({ page }) => {
  await open(page, `${MAIN}  - {type: use, name: other, path: "{{input.part}}.yml"}\n`);
  await change(page, "prompts/draft.md");
  await change(page, "prompts/tone.md");
  await openFile(page, "main.yml");
  await page.getByRole("button", { name: "▶ Run" }).click();
  const dialog = page.getByRole("dialog", { name: "Run" });
  await expect(dialog).toContainText("▲ Not saved: prompts/tone.md. If the run reads it, it gets what is on the disk.");
  expect(await onDisk(page, "prompts/draft.md")).toContain("# mine");
  await dialog.getByRole("button", { name: "Run", exact: true }).click();
  await expect(page.getByRole("tab", { name: "Flow" })).toHaveAttribute("aria-selected", "true");
  expect(await onDisk(page, "prompts/tone.md")).not.toContain("# mine");
});

test("a new run from a step has the document as the editor shows it", async ({ page }) => {
  await run(page, 90_000);
  await page.keyboard.press("1");
  await page.locator(".cm-content").click();
  await page.keyboard.press("ControlOrMeta+Home");
  await page.keyboard.type("# mine\n");
  await page.locator(".tree-row", { hasText: "review" }).first().click();
  await page.keyboard.press("2");
  await pane(page, "Timeline")
    .getByRole("button", { name: /^pass 2 · review/ })
    .click();
  await page.clock.runFor(100);
  expect(await onDisk(page, "issue.yml")).not.toContain("# mine");
  await page.keyboard.press("g");
  await expect(page.getByRole("dialog", { name: "Go On from Here" })).toBeVisible();
  expect(await onDisk(page, "issue.yml")).toMatch(/^# mine\n/);
});

test("a prompt that is kept in its file is what Run Again runs", async ({ page }) => {
  const [file, then, now] = ["prompts/review.md", "Ask for one change.\n", "Approve it.\n"];
  await run(page, 90_000, "&prompt=file");
  await writeOnDisk(page, file, then);
  const document = (await onDisk(page, "issue.yml"))!;
  const inFile = document.replace(/(name: review\n +template: )\|\n( {14}.*\n)+/, `$1{file: ${file}}\n`);
  expect(inFile).toContain(`{file: ${file}}`);
  await writeOnDisk(page, "issue.yml", inFile);
  // The page looks at the disk once a second.
  await page.clock.runFor(2_000);
  await pane(page, "Timeline")
    .getByRole("button", { name: /^pass 2 · review/ })
    .click();
  await page.clock.runFor(100);
  await page.keyboard.press("r");
  await expect(page.getByRole("textbox", { name: "The prompt" })).toHaveText(then.trim());
  await page.keyboard.press("ControlOrMeta+a");
  await page.keyboard.type(now.trim());
  await page.keyboard.press("Control+s");
  await expect(page.getByText(`Kept in ${file}. It isn’t saved yet`)).toBeVisible();
  expect(await onDisk(page, file)).toBe(then);
  await page.keyboard.press("Escape");
  await page.keyboard.press("Escape");
  await page.getByRole("button", { name: "▶ Run Again" }).click();
  await expect(page.getByRole("dialog", { name: "Run" })).toBeVisible();
  expect(await onDisk(page, file)).toBe(now);
});
