import { expect, test as base, type Page } from "@playwright/test";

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

async function open(page: Page, address = "") {
  await page.goto(`/?platform=linux${address}`);
  await page.waitForSelector("html[data-ready]");
  await page.evaluate(() => document.fonts.ready);
}

const SCREENS = ["Runs", "Write", "Flow", "Store", "Compare"];
const heading = (page: Page) => page.getByRole("heading", { level: 1 });

test.describe("pictures", () => {
  // For a picture Playwright adds a style of its own, which the page's policy refuses. The other
  // tests open every screen under the policy.
  test.use({ bypassCSP: true });

  for (const theme of ["catppuccin-mocha", "gruvbox-light"]) {
    test(`looks as designed in ${theme}`, async ({ page }) => {
      await open(page, `&theme=${theme}`);
      for (const [key, name] of SCREENS.entries()) {
        await page.keyboard.press(String(key));
        await expect(heading(page)).toHaveText(name);
        await expect.soft(page).toHaveScreenshot(`${name.toLowerCase()}-${theme}.png`);
      }
      await page.keyboard.press("Control+,");
      await expect(heading(page)).toHaveText("Settings");
      await expect.soft(page).toHaveScreenshot(`settings-${theme}.png`);
    });
  }
});

test("panes are resized with the mouse and the keyboard, and stay so", async ({ page }) => {
  await open(page);
  await page.keyboard.press("Control+,");
  const themes = page.getByRole("region", { name: "Themes" });
  const width = async () => Math.round((await themes.boundingBox())!.width);
  const handle = page.getByRole("separator", { name: "Resize Themes" });
  const first = await width();

  const box = (await handle.boundingBox())!;
  await page.mouse.move(box.x + box.width / 2, box.y + 200);
  await page.mouse.down();
  await page.mouse.move(box.x + box.width / 2 + 90, box.y + 200, { steps: 5 });
  await page.mouse.up();
  const dragged = await width();
  expect(dragged).toBeGreaterThan(first + 70);

  await handle.focus();
  await page.keyboard.press("ArrowLeft");
  await expect.poll(width).toBeLessThan(dragged);
  const last = await width();

  await page.reload();
  await page.waitForSelector("html[data-ready]");
  await page.keyboard.press("Control+,");
  // Sizes are kept in whole percents.
  await expect.poll(async () => Math.abs((await width()) - last)).toBeLessThan(10);
});

test("everything fits in the smallest window, with the left pane in a drawer", async ({ page }) => {
  await page.setViewportSize({ width: 960, height: 600 });
  await open(page, "&platform=macos");
  for (const key of ["0", "1", "2", "3", "4", "Control+,"]) {
    await page.keyboard.press(key);
    for (const name of SCREENS) await expect(page.getByRole("tab", { name })).toBeInViewport({ ratio: 1 });
    await expect(page.getByRole("button", { name: "Help" })).toBeInViewport({ ratio: 1 });
  }
  const drawer = page.getByRole("dialog", { name: "Themes" });
  await expect(drawer).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(drawer).toBeHidden();
  await expect(heading(page)).toHaveText("Settings");
  await page.getByRole("button", { name: "Themes" }).click();
  await expect(drawer).toBeVisible();
  await page.keyboard.press("ArrowUp");
  await page.keyboard.press("Enter");
  await page.keyboard.press("Escape");
  await page.keyboard.press("Escape");
  await expect(heading(page)).toHaveText("Compare");
});

test("a button acts when the mouse button goes down, and not again when it comes up", async ({ page }) => {
  await open(page);
  await page.getByRole("tab", { name: "Flow" }).hover();
  await page.mouse.down();
  await expect(heading(page)).toHaveText("Flow");
  await page.mouse.up();
  await page.getByRole("button", { name: "Help" }).hover();
  await page.mouse.down();
  await expect(page.getByRole("dialog", { name: "Help" })).toBeVisible();
  await page.mouse.up();
  await expect(page.getByRole("dialog", { name: "Help" })).toBeVisible();
});

test("text can still be selected", async ({ page }) => {
  await open(page);
  await page.keyboard.press("Control+,");
  const words = (await page.getByText("One change:").boundingBox())!;
  await page.mouse.move(words.x + 1, words.y + words.height / 2);
  await page.mouse.down();
  await page.mouse.move(words.x + words.width + 60, words.y + words.height / 2, { steps: 4 });
  await page.mouse.up();
  expect(await page.evaluate(() => getSelection()?.toString())).toContain("One change:");
});

test("the window follows the system's light and dark", async ({ page }) => {
  await page.emulateMedia({ colorScheme: "dark" });
  await open(page);
  const scheme = () => page.evaluate(() => document.documentElement.style.colorScheme);
  await page.keyboard.press("Control+,");
  await page.getByRole("button", { name: "Follow the System’s Light and Dark" }).click();
  expect(await scheme()).toBe("dark");
  await page.emulateMedia({ colorScheme: "light" });
  await expect.poll(scheme).toBe("light");
});

test("the palette finds a command by some of its letters, and gives the focus back", async ({ page }) => {
  await open(page);
  await page.keyboard.press("Control+k");
  await page.keyboard.type("cmp");
  await page.keyboard.press("Enter");
  await expect(heading(page)).toHaveText("Compare");
  await expect(page.getByRole("dialog")).toHaveCount(0);
  await page.keyboard.press("0");
  await expect(heading(page)).toHaveText("Runs");
});

test("the focus is always visible", async ({ page, browserName }) => {
  // In WebKit the system's setting decides whether Tab stops at buttons. With Option it always does.
  const tab = browserName === "webkit" ? "Alt+Tab" : "Tab";
  await open(page);
  await page.keyboard.press("Control+,");
  const seen = new Set<string>();
  for (let step = 0; step < 24; step++) {
    await page.keyboard.press(tab);
    const focus = await page.evaluate(() => {
      const element = document.activeElement as HTMLElement;
      if (element === document.body) return null;
      const name = element.getAttribute("aria-label") ?? element.textContent ?? "";
      const pane = element.closest<HTMLElement>(".pane");
      const line = getComputedStyle(element, "::after").backgroundColor;
      const inFocus = getComputedStyle(document.documentElement).getPropertyValue("--c-border-focused");
      const probe = document.createElement("i");
      probe.style.color = inFocus;
      document.body.append(probe);
      const color = getComputedStyle(probe).color;
      probe.remove();
      const outlined = getComputedStyle(element).outlineStyle !== "none";
      const paneShowsIt = pane !== null && getComputedStyle(pane).borderTopColor === color;
      return { name, visible: outlined || line === color || paneShowsIt };
    });
    if (!focus) continue;
    seen.add(focus.name);
    expect(focus, focus.name).toMatchObject({ visible: true });
  }
  expect([...seen].join("|")).toContain("Resize Themes");
  expect([...seen].join("|")).toContain("Help");
});

test("somebody else's older electricity is only replaced after a yes, which can come later", async ({ page }) => {
  await open(page, "&electricity=older");
  const question = page.getByRole("dialog", { name: "Replace the Older electricity?" });
  await expect(question).toContainText("~/bin/electricity is electricity 0.3.0. This Studio brings 0.4.0.");
  await page.getByRole("button", { name: "Keep 0.3.0" }).click();
  await expect(question).toBeHidden();
  await page.getByRole("button", { name: "older than the Studio’s 0.4.0" }).click();
  await page.getByRole("button", { name: "Replace It with 0.4.0" }).click();
  await expect(question).toBeHidden();
  await expect(page.getByText("electricity 0.4.0 in ~/bin")).toBeInViewport({ ratio: 1 });
});

test("a first start says how a terminal finds electricity", async ({ page }) => {
  await open(page, "&electricity=new");
  const advice = page.getByRole("dialog", { name: "Use electricity in a Terminal" });
  await expect(advice).toContainText('export PATH="$HOME/.local/bin:$PATH"');
  await page.keyboard.press("Enter");
  await expect(advice).toBeHidden();
  await page.keyboard.press("2");
  await expect(heading(page)).toHaveText("Flow");
});
