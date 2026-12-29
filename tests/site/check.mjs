// Opens the home page in Chromium, Firefox and WebKit, over HTTP.
// It fails when the page logs an error, asks for something from another site, is wider than the screen,
// or needs its scripts to be read; when a download button offers a visitor the wrong package; and when a phone
// doesn't get its own video.
//
//   scripts/build-site.sh --no-video /tmp/circuitry-site
//   node tests/site/check.mjs /tmp/circuitry-site [chromium firefox webkit]        (needs the npm package `playwright`)
import { createServer } from "node:http";
import { readFile } from "node:fs/promises";
import { extname, join, normalize } from "node:path";
import * as playwright from "playwright";

const [folder, ...names] = process.argv.slice(2);
if (!folder) throw new Error("usage: node tests/site/check.mjs <folder> [browsers]");
const TYPES = { ".html": "text/html; charset=utf-8", ".css": "text/css", ".js": "text/javascript", ".svg": "image/svg+xml", ".webp": "image/webp", ".png": "image/png", ".ico": "image/x-icon", ".woff2": "font/woff2", ".vtt": "text/vtt", ".txt": "text/plain" };
const server = createServer(async (request, response) => {
  const path = decodeURIComponent(new URL(request.url, "http://x").pathname);
  const file = path === "/" ? "index.html" : normalize(path.slice(1));
  try {
    if (file.startsWith("..")) throw new Error("outside");
    const body = await readFile(join(folder, file));
    response.writeHead(200, { "content-type": TYPES[extname(file)] ?? "application/octet-stream" }).end(body);
  } catch {
    response.writeHead(404).end();
  }
});
await new Promise((ready) => server.listen(0, "127.0.0.1", ready));
const home = `http://127.0.0.1:${server.address().port}/`;

/** Who comes: what the browser says of the computer, and what the buttons then offer (no file: the list opens). */
const VISITORS = [
  { who: "a Mac", agent: "Macintosh; Intel Mac OS X 10_15_7", platform: "MacIntel", says: "Download for macOS", file: "macos.dmg" },
  { who: "Chrome on a Mac", agent: "Macintosh; Intel Mac OS X 10_15_7", platform: "MacIntel", hints: { platform: "macOS", architecture: "arm" }, says: "Download for macOS", file: "macos.dmg" },
  { who: "Windows", agent: "Windows NT 10.0; Win64; x64", platform: "Win32", says: "Download for Windows", file: "windows-x86_64.exe" },
  { who: "Windows on Arm", agent: "Windows NT 10.0; Win64; x64", platform: "Win32", hints: { platform: "Windows", architecture: "arm" }, says: "Download for Windows", file: "windows-aarch64.exe" },
  { who: "Ubuntu", agent: "X11; Ubuntu; Linux x86_64", platform: "Linux x86_64", says: "Download for Linux", file: "linux-x86_64.deb" },
  { who: "Fedora on Arm", agent: "X11; Fedora; Linux aarch64", platform: "Linux aarch64", says: "Download for Linux", file: "linux-aarch64.rpm" },
  { who: "a Linux that doesn't say which", agent: "X11; Linux x86_64", platform: "Linux x86_64", says: "Download for Linux", first: "Debian, Ubuntu" },
  { who: "Ubuntu on a processor without a package", agent: "X11; Ubuntu; Linux riscv64", platform: "Linux riscv64", says: "Download for Linux", first: "Debian, Ubuntu" },
  { who: "an Android tablet that asks for the pages of a computer", agent: "X11; Linux x86_64", platform: "Linux armv81", touch: 5, says: "Download", first: "macOS" },
  { who: "an iPhone", agent: "iPhone; CPU iPhone OS 19_1 like Mac OS X", platform: "iPhone", touch: 5, says: "Download", first: "macOS" },
  { who: "an iPad", agent: "Macintosh; Intel Mac OS X 10_15_7", platform: "MacIntel", touch: 5, says: "Download", first: "macOS" },
  { who: "an Android phone", agent: "Linux; Android 16; Pixel 10", platform: "Linux armv81", touch: 5, hints: { platform: "Android", architecture: "" }, says: "Download", first: "macOS" },
  { who: "FreeBSD", agent: "X11; FreeBSD amd64", platform: "FreeBSD amd64", says: "Download", first: "macOS" },
];

/** The two buttons, as each of these visitors sees them. */
async function downloads(browser, name) {
  for (const { who, agent, platform, touch = 0, hints, says, file, first } of VISITORS) {
    const where = `${name}, ${who}`;
    const context = await browser.newContext({ viewport: { width: 1280, height: 800 }, userAgent: `Mozilla/5.0 (${agent})` });
    await context.addInitScript(([platform, touch, hints]) => {
      const is = (name, value) => Object.defineProperty(navigator, name, { get: () => value, configurable: true });
      is("platform", platform);
      is("maxTouchPoints", touch);
      is("userAgentData", hints && { platform: hints.platform, getHighEntropyValues: async () => hints });
    }, [platform, touch, hints]);
    const page = await context.newPage();
    page.on("pageerror", (error) => wrong.push(`${where}: ${error.message}`));
    await page.route("https://github.com/**", (route) => route.fulfill({ status: 204 })); // like a download: the page stays
    await page.goto(home, { waitUntil: "networkidle" });
    for (const place of [".top", ".hero"]) {
      const go = page.locator(`${place} .go`), summary = page.locator(`${place} summary`), list = page.locator(`${place} .download ul`);
      const button = file ? go : summary;
      if ((await go.count()) !== (file ? 1 : 0)) wrong.push(`${where}: ${place} has ${await go.count()} direct links`);
      if ((await button.innerText()).trim() !== says) wrong.push(`${where}: ${place} says “${await button.innerText()}”, not “${says}”`);
      if (file && !(await go.getAttribute("href")).endsWith(`/releases/latest/download/circuitry-studio-${file}`)) wrong.push(`${where}: ${place} leads to ${await go.getAttribute("href")}`);
      // The list: with the keyboard, and closed by Escape, by a click elsewhere, and by the other one.
      await summary.focus();
      await page.keyboard.press("Enter");
      if (!(await list.isVisible())) wrong.push(`${where}: ${place}, the list doesn't open`);
      if (first && !(await list.locator("li").first().innerText()).startsWith(first)) wrong.push(`${where}: ${place}, the list begins with ${await list.locator("li").first().innerText()}`);
      await page.keyboard.press("Escape");
      if (await list.isVisible()) wrong.push(`${where}: ${place}, Escape doesn't close the list`);
      if (!(await summary.evaluate((it) => it === document.activeElement))) wrong.push(`${where}: ${place}, Escape loses the place`);
      await page.keyboard.press("Enter");
      await list.locator("a").first().focus();
      await page.keyboard.press("Enter");
      if (await list.isVisible()) wrong.push(`${where}: ${place}, the list stays when something is chosen`);
      if (!(await summary.evaluate((it) => it === document.activeElement))) wrong.push(`${where}: ${place}, choosing with the keyboard loses the place`);
      await summary.click();
      await page.locator("h1").click();
      if (await list.isVisible()) wrong.push(`${where}: ${place}, a click elsewhere doesn't close the list`);
    }
    await page.locator(".hero summary").click();
    await page.locator(".top summary").click();
    if ((await page.locator("details[open]").count()) !== 1) wrong.push(`${where}: two lists are open`);
    // The bar fits at every width, also where a window is narrow or enlarged.
    await page.keyboard.press("Escape");
    for (const width of [1280, 900, 768, 740, 730, 700, 683, 660, 641, 640, 500, 390, 375, 368, 360, 320]) {
      await page.setViewportSize({ width, height: 800 });
      const over = await page.evaluate(() => {
        const bar = document.querySelector(".top"), box = bar.getBoundingClientRect();
        return Math.max(document.documentElement.scrollWidth - document.documentElement.clientWidth, bar.querySelector(".download").getBoundingClientRect().right - box.right);
      });
      if (over > 1) wrong.push(`${where}: at ${width} px the bar is ${Math.round(over)} px too wide`);
    }
    await context.close();
  }
}

/** The video that fits: which picture stands for it, and which file is asked for after a click. */
async function films(browser, name) {
  for (const [width, height, tall] of [[1440, 900, false], [844, 390, false], [820, 1180, false], [390, 844, true], [320, 568, true]]) {
    const where = `${name}, the video at ${width} x ${height}`, page = await browser.newPage({ viewport: { width, height } }), asked = [];
    await page.route("**/*.mp4", (route) => { asked.push(new URL(route.request().url()).pathname.split("/").pop()); return route.abort(); });
    await page.goto(home, { waitUntil: "networkidle" });
    const picture = page.locator(".film img");
    await picture.scrollIntoViewIfNeeded();
    if ((await picture.evaluate((it) => it.currentSrc)).endsWith("vertical.webp") !== tall) wrong.push(`${where}: the wrong picture`);
    await page.locator("a.film").click();
    const video = page.locator(".film video"), box = await video.boundingBox();
    if (box.height > box.width !== tall) wrong.push(`${where}: ${Math.round(box.width)} x ${Math.round(box.height)}`);
    if ((await video.locator("track").count()) !== (tall ? 0 : 1)) wrong.push(`${where}: captions twice, or not at all`);
    for (let i = 0; i < 50 && !asked.length; i++) await page.waitForTimeout(100);
    if (!asked.length || asked.some((it) => it !== `circuitry-in-90-seconds${tall ? "-vertical" : ""}.mp4`)) wrong.push(`${where}: asked for ${asked.join(", ") || "nothing"}`);
    if (tall) {
      await page.setViewportSize({ width: height, height: width });
      const turned = await video.boundingBox();
      if (turned.height > width + 1) wrong.push(`${where}: ${Math.round(turned.height)} px high after the phone is turned`);
    }
    await page.close();
  }
}

const wrong = [];
for (const name of names.length ? names : ["chromium", "firefox", "webkit"]) {
  const browser = await playwright[name].launch();
  // What the browsers say of themselves here is a computer, also in a window as narrow as a phone.
  for (const [width, height, scripts] of [[1440, 900, true], [1024, 768, true], [768, 1024, true], [390, 844, true], [320, 640, true], [1440, 900, false]]) {
    const where = `${name} ${width}${scripts ? "" : " without scripts"}`;
    const page = await browser.newPage({ viewport: { width, height }, javaScriptEnabled: scripts });
    page.on("pageerror", (error) => wrong.push(`${where}: ${error.message}`));
    page.on("console", (message) => { if (message.type() === "error") wrong.push(`${where}: ${message.text()}`); });
    page.on("requestfailed", (request) => wrong.push(`${where}: ${request.url()} failed`));
    page.on("response", (response) => { if (response.status() >= 400) wrong.push(`${where}: ${response.status()} for ${response.url()}`); });
    page.on("request", (request) => { if (!request.url().startsWith(home)) wrong.push(`${where}: asked for ${request.url()}`); });
    await page.goto(home, { waitUntil: "networkidle" });
    if (!(await page.getByRole("heading", { level: 1 }).isVisible())) wrong.push(`${where}: no heading`);
    if (!(await page.locator("#install").innerText()).includes("install.sh | sh")) wrong.push(`${where}: no install command`);
    if ((await page.locator(".install button").isVisible()) && !scripts) wrong.push(`${where}: a copy button that can't work`);
    // Both download buttons are in the first screen. Without scripts the one in the bar leads to the list.
    for (const place of [".top", ".hero"]) {
      const button = page.locator(scripts || place === ".hero" ? `${place} .download` : ".top .to-download"), box = await button.boundingBox();
      if (!box || box.y + box.height > height) wrong.push(`${where}: ${place}, no download button in the first screen`);
    }
    if (!scripts) {
      await page.locator(".hero summary").click();
      if ((await page.locator(".hero .download li a:visible").count()) !== 10) wrong.push(`${where}: the list of downloads doesn't open`);
    }
    if (scripts) {
      const over = await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
      if (over > 0) wrong.push(`${where}: ${over} px wider than the screen`);
    }
    await page.close();
  }
  await downloads(browser, name);
  await films(browser, name);
  await browser.close();
  console.log(`${name}: looked at`);
}
server.close();
if (wrong.length) {
  console.error([...new Set(wrong)].join("\n"));
  process.exit(1);
}
console.log("the home page is fine");
