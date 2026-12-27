/** Each kind of text in the drawing. drawing.css gives them the same type. */
export const TEXT_FONTS = {
  title: "650 16px 'Geist Variable'",
  /** Of a step that a model wrote. */
  small: "650 14.5px 'Geist Variable'",
  question: "600 16px 'Geist Variable'",
  note: "450 13.5px 'Geist Mono Variable'",
  frame: "700 16.5px 'Geist Variable'",
  aside: "500 14.5px 'Geist Variable'",
  label: "600 14.5px 'Geist Variable'",
  answer: "700 15.5px 'Geist Variable'",
} as const;

export type TextStyle = keyof typeof TEXT_FONTS;

/** How wide a text is, in pixels. */
export type Measure = (text: string, style: TextStyle) => number;

/** Measures with the page's own typeface. Only right once `drawingFontsLoaded` has settled. */
export function canvasMeasure(): Measure {
  const context = document.createElement("canvas").getContext("2d");
  const known = new Map<string, number>();
  return (text, style) => {
    const key = `${style} ${text}`;
    let width = known.get(key);
    if (width === undefined) {
      if (!context) return text.length * 8;
      context.font = TEXT_FONTS[style];
      width = context.measureText(text).width;
      known.set(key, width);
    }
    return width;
  };
}

/** A canvas doesn't wait for a typeface as the page's own text does. */
export async function drawingFontsLoaded(): Promise<void> {
  await Promise.allSettled(Object.values(TEXT_FONTS).map((font) => document.fonts?.load(font)));
}

/** The text, or as much of it as there is room for, with `…`. An expression keeps its two ends, for they tell it apart. */
export function cut(text: string, width: number, style: TextStyle, measure: Measure, keepEnd = false): string {
  if (measure(text, style) <= width) return text;
  const letters = Array.from(text);
  const shortened = (count: number) => {
    const end = keepEnd ? Math.floor(count / 2) : 0;
    const start = letters
      .slice(0, count - end)
      .join("")
      .trimEnd();
    return `${start}…${end ? letters.slice(-end).join("").trimStart() : ""}`;
  };
  let [fits, tooMany] = [0, letters.length];
  while (tooMany - fits > 1) {
    const middle = (fits + tooMany) >> 1;
    if (measure(shortened(middle), style) <= width) fits = middle;
    else tooMany = middle;
  }
  return shortened(fits);
}
