import { expect, type Page } from "@playwright/test";
import type { FieldDraft } from "../src/core/core";
import { pane, test } from "./run-page";

/** One of the recorded forms on a page of its own. */
async function openForm(page: Page, name: string) {
  await page.goto(`/?platform=linux&form=${name}`);
  await page.waitForSelector("html[data-ready]");
  await page.locator("[data-field] :is(input, textarea)").first().focus();
}
/** What the form would send: its draft, one entry for each field. */
const sent = async (page: Page) => JSON.parse(await page.locator(".form-sent").innerText()) as FieldDraft[];
const answer = (page: Page) => page.keyboard.press("Control+Enter");

/** A run of `release.yml` that waits at its first question. */
async function ask(page: Page, address = "&speed=200&platform=linux", beforeRun = async () => {}, asks = "yes") {
  const mod = address.includes("platform=macos") ? "Meta" : "Control";
  await page.goto(`/?asks=${asks}${address}`);
  await page.waitForSelector("html[data-ready]");
  await page.keyboard.press(`${mod}+o`);
  await page.getByRole("treeitem", { name: "release.yml" }).click();
  await expect(page.getByRole("heading", { level: 1 })).toHaveText("release.yml");
  await page.keyboard.press(`${mod}+Enter`);
  await expect(page.getByRole("dialog")).toBeVisible();
  await beforeRun();
  await page.getByRole("dialog").getByRole("button", { name: "Run" }).click();
  await expect(page.getByRole("tab", { name: "Flow" })).toHaveAttribute("aria-selected", "true");
}
const question = (page: Page) => pane(page, "Question");
const banner = (page: Page) => page.getByRole("banner");

test("every kind of field is answered with the keys alone", async ({ page }) => {
  await openForm(page, "every_kind");
  const { keyboard } = page;
  await expect(page.getByRole("textbox", { name: "One line" })).toBeFocused();
  await keyboard.press("ControlOrMeta+a");
  await keyboard.type("another text");
  await keyboard.press("Tab");
  await keyboard.type("two");
  await keyboard.press("Enter");
  await keyboard.type("lines");
  await keyboard.press("Tab");
  await keyboard.type("12");
  await keyboard.press("Tab");
  await expect(page.getByRole("textbox", { name: /A number between two ends/ })).toBeFocused();
  await keyboard.press("Tab");
  await expect(page.getByRole("slider")).toBeFocused();
  await keyboard.press("ArrowRight");
  await keyboard.press("Tab");
  await expect(page.getByRole("switch")).toBeFocused();
  await keyboard.press("Space");
  await expect(page.getByRole("switch")).not.toBeChecked();
  await keyboard.press("Tab");
  await expect(page.getByRole("radio", { name: "low" })).toBeFocused();
  await keyboard.press("ArrowDown");
  await expect(page.getByRole("radio", { name: "high" })).toBeChecked();
  // The answer in one's own words has the focus as soon as it is chosen.
  await keyboard.press("ArrowDown");
  await expect(page.getByRole("textbox", { name: /in your own words/ })).toBeFocused();
  await keyboard.type("in between");
  await keyboard.press("Tab");
  await expect(page.getByRole("checkbox", { name: "New" })).toBeFocused();
  await keyboard.press("Tab");
  await keyboard.press("Space");
  await expect(page.getByRole("checkbox", { name: "Fixed" })).toBeChecked();
  await page.getByRole("checkbox", { name: "first" }).focus();
  await keyboard.press("Alt+ArrowDown");
  await expect(page.getByRole("checkbox", { name: "first" })).toBeFocused();
  await keyboard.press("Alt+ArrowDown");
  await expect(page.getByRole("status").filter({ hasText: "first: 3 of 3" })).toBeAttached();
  await page.getByRole("textbox", { name: /As many as you like/ }).focus();
  await keyboard.type("one");
  await keyboard.press("Enter");
  await keyboard.type("two");
  await page.getByRole("textbox", { name: /^A file/ }).focus();
  await keyboard.press("Tab");
  await expect(page.getByRole("button", { name: "Choose a File…" })).toBeFocused();
  await keyboard.press("Enter");
  await expect(page.getByRole("textbox", { name: /^A file/ })).toHaveValue("notes/plan.md");
  await answer(page);

  const [line, lines, count, share, sure, level, tags, order, names, day, hour, , file] = await sent(page);
  expect([line, lines, count, share].map((field) => field!.text)).toEqual(["another text", "two\nlines", "12", "0.51"]);
  expect([sure!.yes, level!.own, tags!.chosen, order!.chosen]).toEqual([false, ["in between"], [0, 1], [1, 2, 0]]);
  expect([names, day, hour, file].map((field) => field!.text)).toEqual(["one\ntwo", "2026-12-30", "", "notes/plan.md"]);
});

test("a list takes several answers of one’s own, also in an order", async ({ page }) => {
  await openForm(page, "own_answers");
  const own = (question: string) => page.getByRole("textbox", { name: `${question}, in your own words` });
  const topics = own("Which topics?");
  await expect(topics).toHaveCount(3);
  await expect(topics.nth(0)).toHaveValue("errors");
  await expect(topics.nth(1)).toHaveValue("limits");
  await topics.nth(2).focus();
  await page.keyboard.type("speed");
  // There is room for one more, and the keys stay where they were.
  await expect(topics).toHaveCount(4);
  await expect(topics.nth(2)).toBeFocused();
  await expect(topics.nth(2)).toHaveValue("speed");

  const rows = page.getByRole("list", { name: "In this order" }).getByRole("listitem");
  await expect(rows).toContainText(["lint", "build", "test"]);
  await own("In which order?").first().fill("format");
  await expect(rows).toContainText(["format", "build", "test"]);
  await page.getByRole("button", { name: "Move format Down" }).press("Enter");
  await expect(rows).toContainText(["build", "format", "test"]);
  // The button is off at the end of the list, and the keys stay in the row.
  await expect(page.getByRole("checkbox", { name: "format" })).toBeFocused();
  await topics.first().focus();
  await answer(page);
  const [list, order] = await sent(page);
  expect([list!.chosen, list!.own]).toEqual([
    [2, 3, 4],
    ["errors", "limits", "speed"],
  ]);
  expect([order!.chosen, order!.own]).toEqual([[0, 2], ["format"]]);
});

test("a mistake is said at its field, which gets the keys", async ({ page }) => {
  await openForm(page, "every_kind");
  const count = page.getByRole("textbox", { name: "A whole number" });
  await expect(page.getByText("needs an answer")).toHaveCount(0);
  await answer(page);
  await expect(count).toBeFocused();
  await expect(count).toHaveAccessibleDescription(/needs an answer/);
  await page.keyboard.type("many");
  await expect(count).toHaveAccessibleDescription(/must be a number, not 'many'/);
  await expect(page.locator(".form-sent")).toHaveCount(0);
});

test("an order is dragged", async ({ page }) => {
  await openForm(page, "every_kind");
  const rows = page.getByRole("list", { name: "In this order" }).getByRole("listitem");
  await rows.last().scrollIntoViewIfNeeded();
  await expect(rows).toContainText(["first", "second", "third"]);
  const from = (await rows.nth(2).locator(".order-handle").boundingBox())!;
  const to = (await rows.nth(0).boundingBox())!;
  await page.mouse.move(from.x + from.width / 2, from.y + from.height / 2);
  await page.mouse.down();
  await page.mouse.move(from.x, to.y + to.height / 2, { steps: 8 });
  await expect(rows).toContainText(["third", "first", "second"]);
  await page.mouse.up();
  // After the button is let go of, the row stays.
  await page.mouse.move(from.x, from.y, { steps: 3 });
  await expect(rows).toContainText(["third", "first", "second"]);
});

test("a form of a hundred fields, a thousand options and a long text is quick", async ({ page }) => {
  await openForm(page, "big");
  const search = page.getByRole("combobox", { name: "Search in: Question 1" });
  await search.focus();
  /** How long the page is busy after it was touched, the best of a few times: other programs have the computer too. */
  const quickest = async (act: () => Promise<void>, times = 5) => {
    const took: number[] = [];
    for (let time = 0; time < times; time++) {
      await page.evaluate(() => {
        const began = () => {
          const start = performance.now();
          requestAnimationFrame(() => setTimeout(() => (document.body.dataset.took = String(performance.now() - start))));
        };
        delete document.body.dataset.took;
        for (const event of ["keydown", "click"]) window.addEventListener(event, began, { capture: true, once: true });
      });
      await act();
      const read = () => page.evaluate(() => document.body.dataset.took);
      await expect.poll(read).toBeDefined();
      took.push(Number(await read()));
    }
    return Math.min(...took);
  };
  expect(await quickest(() => page.keyboard.press("9")), "a letter in the search").toBeLessThan(250);
  await search.fill("option 987");
  await expect(page.getByRole("option")).toHaveCount(1);
  await page.keyboard.press("Enter");
  await expect(page.locator(".options-chosen")).toHaveText("Chosen: Option 987");
  await page.getByRole("textbox", { name: "Question 100" }).focus();
  expect(await quickest(() => page.keyboard.press("x")), "a letter in a field").toBeLessThan(250);
  const all = page.getByRole("button", { name: /Show (All|Less)/ });
  expect(await quickest(() => all.click(), 4), "the whole text").toBeLessThan(1000);
  await answer(page);
  const draft = await sent(page);
  expect([draft[0]!.chosen, draft[99]!.text]).toEqual([[986], "xxxxx"]);
});

test("a form with pages is gone through with the keys, to a last look at the answers", async ({ page }) => {
  await openForm(page, "pages");
  const here = page.getByRole("navigation", { name: "Pages" }).locator("[aria-current=step]");
  await expect(here).toHaveText("Place");
  await answer(page);
  // Nothing was chosen, so it stays there.
  await expect(here).toHaveText("Place");
  await page.keyboard.press("2");
  await expect(page.getByRole("cell", { name: "18 km" })).toBeVisible();
  await answer(page);
  await expect(here).toHaveText("Time");
  const nights = page.getByRole("textbox", { name: /How many nights/ });
  await expect(nights).toBeFocused();
  await expect(page.getByRole("textbox", { name: "Why so long?" })).toHaveCount(0);
  await page.keyboard.press("ControlOrMeta+a");
  await page.keyboard.type("9");
  await page.getByRole("textbox", { name: "Why so long?" }).fill("To rest");
  await answer(page);
  await expect(here).toHaveText("The Rest");
  await answer(page);
  await expect(here).toHaveText("Your Answers");
  await expect(page.locator(".form-review > div")).toHaveText([/Where to\?\s*The Hills/, /9/, /To rest/, /nothing/]);
  await answer(page);
  const draft = await sent(page);
  expect([draft[0]!.chosen, draft[1]!.text, draft[2]!.text]).toEqual([[1], "9", "To rest"]);
});

test("a run is answered to its end, and says how long it waited", async ({ page }) => {
  await ask(page);
  await expect(question(page)).toBeVisible();
  await expect(banner(page)).toContainText("Waits for You");
  const box = page.locator(".question-box");
  for (let nth = 1; nth <= 3; nth++) {
    // Whoever has answered one has the keys in the next one, too.
    await expect(box.locator("[data-field] :focus"), `question ${nth}`).toBeAttached();
    await page.keyboard.press("1");
    await box.evaluate((element) => element.setAttribute("data-was", ""));
    await answer(page);
    await expect(page.locator(".question-box[data-was]")).toHaveCount(0);
  }
  await expect(banner(page)).toContainText("Ended");
  await expect(page.getByText(/^Waited/).first()).toBeVisible();
});

test("the first line has room for what waits in the smallest window", async ({ page }) => {
  // On macOS the window's own buttons take some of it.
  await ask(page, "&speed=200&platform=macos");
  await page.setViewportSize({ width: 960, height: 600 });
  await expect(banner(page)).toContainText("Waits for You");
  const stop = page.getByRole("button", { name: /Stop$/ });
  await expect(stop).toBeInViewport({ ratio: 1 });
  await page.keyboard.press("1");
  await expect(question(page).getByRole("button", { name: /^Answer/ })).toBeInViewport({ ratio: 1 });
});

test("an empty day or time says that it is empty", async ({ page }) => {
  await openForm(page, "every_kind");
  const hour = page.locator('[data-field="10"]');
  await expect(hour).toContainText("nothing yet");
  await hour.getByLabel("A time").fill("14:30");
  await expect(hour).not.toContainText("nothing yet");
});

test("what was begun is there again after another screen", async ({ page }) => {
  await ask(page);
  await expect(question(page)).toBeVisible();
  await page.keyboard.press("2");
  const change = page.getByRole("textbox", { name: "What should the model change?" });
  await change.fill("Shorter, please");
  await page.keyboard.press("Escape");
  await page.keyboard.press("0");
  await expect(page.getByRole("group", { name: "Waiting for You" })).toBeVisible();
  await page.keyboard.press("a");
  await expect(change).toHaveValue("Shorter, please");
});

test("a leads from one question to the next, from an option and after Later, and back to the first", async ({ page }) => {
  await page.goto("/?platform=linux&asks=all");
  await page.waitForSelector("html[data-ready]");
  const which = question(page).locator(".question-others");
  const inForm = page.locator(".form :focus");
  await expect(page.getByRole("group", { name: "Waiting for You" }).getByRole("option")).toHaveCount(2);
  await page.keyboard.press("a");
  await expect(which).toContainText("1 of 2");
  await page.locator(".form :is([type=radio], [type=checkbox])").first().focus();
  await page.keyboard.press("a");
  await expect(which).toContainText("2 of 2");
  await expect(inForm).toBeAttached();
  // There a letter can be a part of the answer.
  if (await page.evaluate(() => document.activeElement!.matches("textarea, [type=text]"))) await page.keyboard.press("Escape");
  else await page.locator(".form").press("Escape");
  await expect(question(page)).toHaveCount(0);
  await page.keyboard.press("a");
  await expect(which).toContainText("1 of 2");
  await expect(inForm).toBeAttached();
  await page.keyboard.press("Escape");
  await expect(question(page)).toHaveCount(0);
  await page.keyboard.press("a");
  await expect(which).toContainText("2 of 2");
});

test("a number that an option doesn't have leads to no other screen", async ({ page }) => {
  await ask(page);
  await expect(page.locator("[data-field] :focus")).toBeAttached();
  await page.keyboard.press("1");
  const options = await page.locator("[data-field]").first().getByRole("radio").count();
  expect(options).toBeLessThan(4);
  for (const number of ["4", "0"]) {
    await page.locator("[data-field] input:checked").focus();
    await page.keyboard.press(number);
    await expect(page.getByRole("tab", { name: "Flow" }), number).toHaveAttribute("aria-selected", "true");
    await expect(question(page)).toBeVisible();
  }
});

/** The document in Write, with the cursor in the step that asks. */
async function writeForm(page: Page, address: string) {
  await page.goto(`/?platform=linux&asks=yes${address}`);
  await page.waitForSelector("html[data-ready]");
  await page.keyboard.press("Control+o");
  await page.getByRole("treeitem", { name: "release.yml" }).click();
  await page.locator(".tree-row", { hasText: "page" }).first().click();
  await expect(page.getByRole("radio", { name: "Stop Here" })).toBeVisible();
}

test.describe("pictures", () => {
  // For a picture Playwright adds a style of its own, which the page's policy refuses.
  test.use({ bypassCSP: true });
  for (const theme of ["catppuccin-mocha", "gruvbox-light"]) {
    test(`The questions of runs look as designed in ${theme}`, async ({ page }) => {
      await page.clock.setFixedTime(new Date("2026-12-24T21:10:00Z"));
      await page.goto(`/?platform=linux&asks=all&theme=${theme}`);
      await page.waitForSelector("html[data-ready]");
      await page.keyboard.press("0");
      await expect(page.getByRole("group", { name: "Waiting for You" }).getByRole("option")).toHaveCount(2);
      await expect.soft(page).toHaveScreenshot(`questions-${theme}.png`);
      await page.keyboard.press("a");
      await expect(question(page)).toBeVisible();
      await expect.soft(page).toHaveScreenshot(`questions-one-${theme}.png`);
    });
    test(`The question of a run looks as designed in ${theme}`, async ({ page }) => {
      const began = new Date("2026-12-24T21:09:43.500Z").getTime();
      await page.clock.install({ time: began - 60_000 });
      await ask(page, `&platform=linux&theme=${theme}`, async () => {
        await page.clock.pauseAt(began);
      });
      await page.clock.runFor(192_000);
      await expect(banner(page)).toContainText("Waits for You");
      await expect.soft(page).toHaveScreenshot(`question-${theme}.png`);
    });
    test(`Runs that were put aside look as designed in ${theme}`, async ({ page }) => {
      const began = new Date("2026-12-24T21:09:43.500Z").getTime();
      await page.clock.install({ time: began - 60_000 });
      await ask(
        page,
        `&platform=linux&theme=${theme}`,
        async () => {
          await page.clock.pauseAt(began);
        },
        "paused",
      );
      await page.clock.runFor(192_000);
      await expect(banner(page)).toContainText("Paused");
      await expect(question(page)).toContainText("your answer starts it again");
      await expect.soft(page).toHaveScreenshot(`paused-${theme}.png`);
      await page.keyboard.press("Escape");
      await page.keyboard.press("0");
      await expect(page.getByRole("group", { name: "Paused" }).getByRole("option")).toHaveCount(3);
      await expect.soft(page).toHaveScreenshot(`paused-runs-${theme}.png`);
    });
    test(`Every kind of field looks as designed in ${theme}`, async ({ page }) => {
      await page.clock.setFixedTime(new Date("2026-12-24T21:10:00Z"));
      await page.setViewportSize({ width: 720, height: 1900 });
      await openForm(page, `every_kind&theme=${theme}`);
      // WebKit shows today's date there while it is empty, whatever the page's clock says.
      const mask = [page.getByLabel("A day and a time")];
      await expect.soft(page).toHaveScreenshot(`form-${theme}.png`, { mask });
    });
    test(`The form in Write looks as designed in ${theme}`, async ({ page }) => {
      await writeForm(page, `&theme=${theme}`);
      await expect.soft(page).toHaveScreenshot(`form-write-${theme}.png`);
    });
  }
});
