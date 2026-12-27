import { readFileSync, writeFileSync } from "node:fs";
import { expect, test } from "@playwright/test";
import { TEXT_FONTS } from "../src/drawing/measure";

/**
 * The drawing's layout is tested without a browser, with the widths of the typeface's letters in a
 * table. `UPDATE_WIDTHS=1 pnpm exec playwright test font-widths --project chromium` writes it again.
 */
const TABLE = "src/test/font-widths.json";
const LETTERS = [...Array.from({ length: 95 }, (_, index) => String.fromCharCode(32 + index)), "…", "·"];

test("the table of letter widths is the typeface's", async ({ page }) => {
  await page.goto("/");
  await page.waitForSelector("html[data-ready]");
  const widths = await page.evaluate(
    async ({ fonts, letters }) => {
      const context = document.createElement("canvas").getContext("2d")!;
      const found: Record<string, Record<string, number>> = {};
      for (const [style, font] of Object.entries(fonts)) {
        await document.fonts.load(font, letters.join(""));
        context.font = font;
        found[style] = Object.fromEntries(
          letters.map((letter) => [letter, Math.round(context.measureText(letter).width * 100) / 100]),
        );
      }
      return found;
    },
    { fonts: TEXT_FONTS, letters: LETTERS },
  );
  if (process.env.UPDATE_WIDTHS) writeFileSync(TABLE, JSON.stringify(widths, null, 1) + "\n");
  const table = JSON.parse(readFileSync(TABLE, "utf8")) as typeof widths;
  expect(Object.keys(table)).toEqual(Object.keys(widths));
  // Chromium on Linux sets letters on whole pixels, up to half a pixel from where others do.
  for (const [style, letters] of Object.entries(widths))
    for (const [letter, width] of Object.entries(letters))
      expect(Math.abs(width - table[style]![letter]!), `${style} ${letter}`).toBeLessThan(0.51);
});
