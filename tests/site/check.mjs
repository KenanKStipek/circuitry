// Opens the home page in Chromium, Firefox and WebKit, as it is published: under /circuitry/, over HTTP.
// It fails when the page logs an error, asks for something from another site, is wider than the screen,
// or needs its scripts to be read.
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
  const file = path === "/circuitry/" ? "index.html" : normalize(path.replace(/^\/circuitry\//, ""));
  try {
    if (!path.startsWith("/circuitry/") || file.startsWith("..")) throw new Error("outside");
    const body = await readFile(join(folder, file));
    response.writeHead(200, { "content-type": TYPES[extname(file)] ?? "application/octet-stream" }).end(body);
  } catch {
    response.writeHead(404).end();
  }
});
await new Promise((ready) => server.listen(0, "127.0.0.1", ready));
const home = `http://127.0.0.1:${server.address().port}/circuitry/`;

const wrong = [];
for (const name of names.length ? names : ["chromium", "firefox", "webkit"]) {
  const browser = await playwright[name].launch();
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
    if (scripts) {
      const over = await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
      if (over > 0) wrong.push(`${where}: ${over} px wider than the screen`);
    }
    await page.close();
  }
  await browser.close();
  console.log(`${name}: looked at`);
}
server.close();
if (wrong.length) {
  console.error([...new Set(wrong)].join("\n"));
  process.exit(1);
}
console.log("the home page is fine");
