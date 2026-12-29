import { expect, test as base, type Page } from "@playwright/test";
import { TEXT_FONTS, type TextStyle } from "../src/drawing/measure";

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

async function open(page: Page, drawing: string) {
  await page.goto(`/?platform=linux&drawing=${drawing}`);
  await page.waitForSelector("html[data-ready]");
  await page.evaluate(() => document.fonts.ready);
}

const step = (page: Page, name: RegExp) => page.getByRole("button", { name });
const pane = (page: Page) => page.locator(".drawing");
const scrolled = (page: Page) => pane(page).evaluate((element) => [element.scrollLeft, element.scrollTop]);
const drawnWidth = async (page: Page) => (await pane(page).locator("svg").boundingBox())!.width;
/** The view of the pane, and whether the whole drawing is in it. */
const fits = (page: Page) =>
  pane(page).evaluate((element) => element.scrollHeight <= element.clientHeight && element.scrollWidth <= element.clientWidth);

test.describe("pictures", () => {
  // For a picture Playwright adds a style of its own, which the page's policy refuses.
  test.use({ bypassCSP: true, viewport: { width: 1000, height: 860 } });

  for (const theme of ["catppuccin-mocha", "gruvbox-light"])
    for (const [name, address] of [
      ["written", "issue&step=effects[1].then[0].body[1]"],
      ["review", "issue&run=review&step=effects[1].then[0].body[1]"],
      ["plan", "issue&run=plan&step=effects[1].then[1].effects[0]"],
      ["ended", "issue&run=ended&step=effects[1].then[0].while"],
    ])
      test(`the drawing (${name}) looks as designed in ${theme}`, async ({ page }) => {
        await open(page, `${address}&theme=${theme}`);
        await expect.soft(page).toHaveScreenshot(`drawing-${name}-${theme}.png`);
      });
});

for (const name of ["issue", "loops", "big-branches", "long-names", "agents/agent_loop", "agents/wizard"])
  test(`every text of ${name} is inside its box`, async ({ page }) => {
    await open(page, name);
    const outside = await page.evaluate(() =>
      Array.from(document.querySelectorAll<SVGGElement>(".drawing-box:not(.drawing-frame)")).flatMap((box) => {
        const body = box.querySelector<SVGGraphicsElement>(".body")!.getBBox();
        return Array.from(box.querySelectorAll("text")).flatMap((text) => {
          const words = text.getBBox();
          return words.x >= body.x && words.x + words.width <= body.x + body.width - 8 ? [] : [text.textContent];
        });
      }),
    );
    expect(outside).toEqual([]);
  });

test("every text has the type that it is measured in", async ({ page }) => {
  await open(page, "issue&run=ended");
  const places: Record<TextStyle, string> = {
    title: ".drawing-step:not(.written) .title",
    small: ".drawing-step.written .title",
    question: ".drawing-question .title",
    note: ".drawing-step .line",
    frame: ".drawing-frame .title",
    aside: ".drawing-frame .aside",
    label: ".drawing-label.yes",
    answer: ".answer-text",
  };
  for (const [style, place] of Object.entries(places)) {
    const type = await page.evaluate((place) => {
      const { fontWeight, fontSize, fontFamily } = getComputedStyle(document.querySelector(`.drawing ${place}`)!);
      return `${fontWeight} ${fontSize} ${fontFamily.split(",")[0]!.replaceAll(/["']/g, "")}`;
    }, place);
    expect(type, place).toBe(TEXT_FONTS[style as TextStyle].replaceAll("'", ""));
  }
});

test("a step that a model wrote has the sign and the color of a decision until it runs", async ({ page }) => {
  await open(page, "issue&run=plan");
  const sign = (name: RegExp) => step(page, name).locator(".sign");
  const color = (name: RegExp) => sign(name).evaluate((element) => getComputedStyle(element).fill);
  await expect(sign(/^issue_reply/)).toHaveText("◆");
  expect(await color(/^issue_reply/)).toBe(await color(/^Is this a bug/));
  expect(await color(/^changelog_entry/)).not.toBe(await color(/^issue_reply/));
});

test("a drawing that fits is neither zoomed nor moved", async ({ page }) => {
  await open(page, "one-step");
  const width = await drawnWidth(page);
  await expect(page.getByRole("button", { name: "Fit the Drawing" })).toHaveCount(0);
  await pane(page).hover();
  await page.keyboard.down("Control");
  await page.mouse.wheel(0, 300);
  await page.keyboard.up("Control");
  expect(await drawnWidth(page)).toBe(width);
  expect(await fits(page)).toBe(true);
});

test("a large drawing is made to fit with a key, and comes back in its own size", async ({ page }) => {
  await open(page, "hundred-steps");
  const width = await drawnWidth(page);
  expect(await fits(page)).toBe(false);
  await page.keyboard.press("z");
  await expect.poll(() => fits(page)).toBe(true);
  expect(await drawnWidth(page)).toBeLessThan(width / 2);
  await page.getByRole("button", { name: "Fit the Drawing" }).click();
  await expect.poll(() => drawnWidth(page)).toBe(width);
});

test("Control and the wheel zoom around the mouse", async ({ page, browserName }) => {
  test.skip(browserName === "webkit", "Playwright's WebKit sends no Control with the wheel");
  await open(page, "hundred-steps");
  const width = await drawnWidth(page);
  const box = (await step(page, /^step_0_3/).boundingBox())!;
  await page.mouse.move(box.x + 5, box.y + 5);
  await page.keyboard.down("Control");
  await page.mouse.wheel(0, -60);
  await page.keyboard.up("Control");
  await expect.poll(() => drawnWidth(page)).toBeGreaterThan(width * 1.2);
  await expect
    .poll(async () => {
      const now = (await step(page, /^step_0_3/).boundingBox())!;
      return Math.hypot(now.x - box.x, now.y - box.y);
    })
    .toBeLessThan(12);
});

test("a frame is folded and unfolded with a click on the mark before its name", async ({ page }) => {
  await open(page, "issue");
  const mark = step(page, /^fix/).locator(".drawing-fold");
  await mark.click();
  await expect(step(page, /^patch/)).toHaveCount(0);
  await expect(step(page, /^fix/)).toHaveAttribute("aria-expanded", "false");
  await mark.click();
  await expect(step(page, /^patch/)).toBeVisible();
});

test("a large drawing is moved by dragging it, which selects nothing", async ({ page }) => {
  await open(page, "hundred-steps");
  const box = (await step(page, /^step_0_1/).boundingBox())!;
  await page.mouse.move(box.x + 40, box.y + 30);
  await page.mouse.down();
  await page.mouse.move(box.x + 40, box.y - 90, { steps: 4 });
  await page.mouse.up();
  expect(await scrolled(page)).toEqual([0, 120]);
  await expect(page.locator('[aria-pressed="true"]')).toHaveCount(0);
  await step(page, /^step_0_1/).click();
  await expect(step(page, /^step_0_1/)).toHaveAttribute("aria-pressed", "true");
});

test("what is selected with the keyboard comes into view", async ({ page }) => {
  await open(page, "hundred-steps");
  await step(page, /^ask_0/).click();
  for (let i = 0; i < 12; i++) await page.keyboard.press("ArrowDown");
  await expect(page.locator('[aria-pressed="true"]')).toBeInViewport({ ratio: 0.5 });
  expect((await scrolled(page))[1]).toBeGreaterThan(200);
  // The ring shows where the focus is.
  const ring = page.locator('[aria-pressed="true"] > .ring');
  expect(await ring.evaluate((element) => getComputedStyle(element).stroke)).not.toBe("none");
});

test("is laid out again for another width", async ({ page }) => {
  await open(page, "chain");
  const rows = () =>
    page.evaluate(
      () => new Set(Array.from(document.querySelectorAll(".drawing-box .body"), (box) => box.getAttribute("y"))).size,
    );
  const wide = await rows();
  await page.setViewportSize({ width: 700, height: 870 });
  await expect.poll(rows).toBeGreaterThan(wide);
  expect(await fits(page)).toBe(true);
});
