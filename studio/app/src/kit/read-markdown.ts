/*
 * Markdown as models write it, read into blocks. There is no HTML in it: a tag is text like any
 * other. Nothing is loaded either: a picture is a link to it.
 */

export type Inline =
  | { kind: "text" | "code"; text: string }
  | { kind: "strong" | "em" | "del"; inside: Inline[] }
  | { kind: "link"; url: string; inside: Inline[] }
  | { kind: "break" };

export type Item = { blocks: Block[]; /** Of a list of things to do. */ done: boolean | null };

export type Block =
  | { kind: "paragraph"; inside: Inline[] }
  | { kind: "heading"; level: number; inside: Inline[] }
  | { kind: "code"; language: string; text: string }
  | { kind: "quote"; blocks: Block[] }
  | { kind: "list"; start: number | null; items: Item[] }
  | { kind: "table"; head: Inline[][]; rows: Inline[][][] }
  | { kind: "rule" };

const FENCE = /^ {0,3}(`{3,}|~{3,})\s*([^\s`]*)[^`]*$/;
const HEADING = /^ {0,3}(#{1,6})(?:\s+(.*?))?(?:\s+#+)?\s*$/;
const RULE = /^ {0,3}(?:(?:\*[ \t]*){3,}|(?:-[ \t]*){3,}|(?:_[ \t]*){3,})$/;
const ITEM = /^( {0,3})([-*+]|\d{1,9}[.)])(\s+|$)(.*)$/;
const QUOTE = /^ {0,3}> ?/;
const TABLE_RULE = /^\s*\|?\s*:?-+:?\s*(?:\|\s*:?-+:?\s*)*\|?\s*$/;
/** Deeper than this it is text: nobody writes that, and it must not take the page down. */
const DEEPEST = 12;

export const markdown = (text: string): Block[] => blocksOf(text.replaceAll("\r\n", "\n").split("\n"), 0);

const isBlank = (line: string) => line.trim() === "";
const beginsBlock = (line: string) =>
  FENCE.test(line) || HEADING.test(line) || RULE.test(line) || QUOTE.test(line) || /^ {0,3}(?:[-*+]|1[.)])\s+\S/.test(line);
const cells = (line: string) =>
  line
    .trim()
    .replace(/^\|/, "")
    .replace(/(?<!\\)\|$/, "")
    .split(/(?<!\\)\|/)
    .map((cell) => inlineOf(cell.trim().replaceAll("\\|", "|")));

function blocksOf(lines: string[], depth: number): Block[] {
  const blocks: Block[] = [];
  if (depth > DEEPEST) return [{ kind: "paragraph", inside: [{ kind: "text", text: lines.join("\n") }] }];
  let at = 0;
  while (at < lines.length) {
    const line = lines[at]!;
    if (isBlank(line)) {
      at++;
      continue;
    }
    const [, fence, language = ""] = FENCE.exec(line) ?? [];
    if (fence) {
      const inside: string[] = [];
      const margin = /^ */.exec(line)![0].length;
      // One that isn't closed goes on to the end: a reply that is still written ends in the middle of one.
      for (at++; at < lines.length; at++) {
        const end = lines[at]!.trim();
        if (end.length >= fence.length && end === fence[0]!.repeat(end.length)) break;
        inside.push(lines[at]!.replace(new RegExp(`^ {0,${margin}}`), ""));
      }
      at++;
      blocks.push({ kind: "code", language, text: inside.join("\n") });
      continue;
    }
    const heading = HEADING.exec(line);
    if (heading) {
      blocks.push({ kind: "heading", level: heading[1]!.length, inside: inlineOf(heading[2] ?? "") });
      at++;
      continue;
    }
    if (RULE.test(line)) {
      blocks.push({ kind: "rule" });
      at++;
      continue;
    }
    if (QUOTE.test(line)) {
      const inside: string[] = [];
      while (at < lines.length && (QUOTE.test(lines[at]!) || (!isBlank(lines[at]!) && !beginsBlock(lines[at]!)))) {
        inside.push(lines[at++]!.replace(QUOTE, ""));
      }
      blocks.push({ kind: "quote", blocks: blocksOf(inside, depth + 1) });
      continue;
    }
    if (ITEM.test(line)) {
      const list = listAt(lines, at, depth);
      blocks.push(list.block);
      at = list.next;
      continue;
    }
    if (line.includes("|") && TABLE_RULE.test(lines[at + 1] ?? "") && lines[at + 1]!.includes("-")) {
      const head = cells(line);
      const rows: Inline[][][] = [];
      for (at += 2; at < lines.length && lines[at]!.includes("|"); at++) {
        const row = cells(lines[at]!);
        rows.push(head.map((_, column) => row[column] ?? []));
      }
      blocks.push({ kind: "table", head, rows });
      continue;
    }
    const inside = [line.trimStart()];
    for (at++; at < lines.length && !isBlank(lines[at]!) && !beginsBlock(lines[at]!); at++) inside.push(lines[at]!.trimStart());
    blocks.push({ kind: "paragraph", inside: inlineOf(inside.join("\n").trimEnd()) });
  }
  return blocks;
}

function listAt(lines: string[], from: number, depth: number): { block: Block; next: number } {
  const first = ITEM.exec(lines[from]!)!;
  const mark = first[2]!.at(-1)!;
  const items: Item[] = [];
  let at = from;
  while (at < lines.length) {
    const found = ITEM.exec(lines[at]!);
    if (!found || found[2]!.at(-1) !== mark || RULE.test(lines[at]!)) break;
    const [, before, sign, gap, rest] = found as unknown as [string, string, string, string, string];
    const margin = before.length + sign.length + (gap.length > 4 || rest === "" ? 1 : gap.length);
    const todo = /^\[([ xX])\]\s+(.*)$/.exec(rest);
    const inside = [todo ? todo[2]! : rest];
    let next = at + 1;
    for (; next < lines.length; next++) {
      const line = lines[next]!;
      const isInside = /^ */.exec(line)![0].length >= margin;
      if (isBlank(line)) {
        const after = lines.slice(next + 1).find((line) => !isBlank(line));
        if (after === undefined || /^ */.exec(after)![0].length < margin) break;
      } else if (!isInside && (ITEM.test(line) || beginsBlock(line) || isBlank(lines[next - 1]!))) break;
      inside.push(isInside ? line.slice(margin) : line.trimStart());
    }
    items.push({ blocks: blocksOf(inside, depth + 1), done: todo ? todo[1] !== " " : null });
    at = next;
    // Blank lines between two items.
    let ahead = at;
    while (ahead < lines.length && isBlank(lines[ahead]!)) ahead++;
    if (ITEM.test(lines[ahead] ?? "")) at = ahead;
  }
  const start = /^\d/.test(first[2]!) ? Number.parseInt(first[2]!, 10) : null;
  return { block: { kind: "list", start, items }, next: at };
}

/** Only these open, in the system's browser. */
const isWebAddress = (url: string) => /^https?:\/\/[^\s/]/i.test(url);

const WRAPS = [
  { mark: "**", kind: "strong" },
  { mark: "__", kind: "strong" },
  { mark: "~~", kind: "del" },
  { mark: "*", kind: "em" },
  { mark: "_", kind: "em" },
] as const;

export function inlineOf(text: string, depth = 0): Inline[] {
  const found: Inline[] = [];
  let plain = "";
  const add = (inline: Inline) => {
    if (plain) found.push({ kind: "text", text: plain });
    plain = "";
    found.push(inline);
  };
  const isLetter = (at: number) => /[\p{L}\p{N}]/u.test(text[at] ?? "");
  /** Marks without an end, so that a long text isn't looked through again for each. */
  const without = new Set<string>();

  let at = 0;
  scan: while (at < text.length) {
    const char = text[at]!;
    if (char === "\\" && /[!-/:-@[-`{-~]/.test(text[at + 1] ?? "")) {
      plain += text[at + 1]!;
      at += 2;
      continue;
    }
    if (char === "\n") {
      const isHard = / {2}$/.test(plain);
      plain = plain.trimEnd();
      if (isHard) add({ kind: "break" });
      else plain += "\n";
      at++;
      continue;
    }
    if (char === "`") {
      const ticks = /^`+/.exec(text.slice(at, at + 64))![0];
      const end = without.has(ticks) ? -1 : endOfCode(text, at + ticks.length, ticks);
      if (end >= 0) {
        const code = text.slice(at + ticks.length, end).replaceAll("\n", " ");
        add({ kind: "code", text: /^ .*[^ ].* $/.test(code) ? code.slice(1, -1) : code });
        at = end + ticks.length;
        continue;
      }
      without.add(ticks);
      plain += ticks;
      at += ticks.length;
      continue;
    }
    if (depth < DEEPEST && (char === "[" || (char === "!" && text[at + 1] === "["))) {
      const link = linkAt(text, char === "!" ? at + 1 : at);
      if (link) {
        const inside = inlineOf(link.text, DEEPEST);
        if (isWebAddress(link.url))
          add({ kind: "link", url: link.url, inside: inside.length ? inside : [{ kind: "text", text: link.url }] });
        // Anything else can't be opened, so all of it is shown.
        else plain += text.slice(at, link.end);
        at = link.end;
        continue;
      }
    }
    if (depth < DEEPEST) {
      for (const { mark, kind } of WRAPS) {
        if (!text.startsWith(mark, at) || without.has(mark)) continue;
        const start = at + mark.length;
        if (/\s|^$/.test(text[start] ?? "") || (mark[0] === "_" && isLetter(at - 1))) continue;
        const end = endOfWrap(text, start, mark, isLetter);
        if (end < 0) {
          without.add(mark);
          continue;
        }
        add({ kind, inside: inlineOf(text.slice(start, end), depth + 1) });
        at = end + mark.length;
        continue scan;
      }
    }
    if ((char === "h" || char === "H" || char === "<") && !isLetter(at - 1)) {
      const [whole, url] = /^<(https?:\/\/[^\s<>]+)>|^https?:\/\/[^\s<>`"]+/i.exec(text.slice(at, at + 2048)) ?? [];
      // The point at the end of a sentence isn't the address's.
      const address = url ?? whole?.replace(/[.,:;!?'*_)\]]+$/, "");
      if (address && isWebAddress(address)) {
        add({ kind: "link", url: address, inside: [{ kind: "text", text: address }] });
        at += url ? whole!.length : address.length;
        continue;
      }
    }
    plain += char;
    at++;
  }
  if (plain) found.push({ kind: "text", text: plain });
  return found;
}

function endOfCode(text: string, from: number, ticks: string): number {
  for (let at = text.indexOf(ticks, from); at >= 0; at = text.indexOf(ticks, at + 1)) {
    if (text[at + ticks.length] !== "`" && text[at - 1] !== "`") return at;
  }
  return -1;
}

function endOfWrap(text: string, from: number, mark: string, isLetter: (at: number) => boolean): number {
  for (let at = text.indexOf(mark, from + 1); at >= 0; at = text.indexOf(mark, at + mark.length)) {
    const isLonger = mark.length === 1 && (text[at + 1] === mark || text[at - 1] === mark);
    if (/\s/.test(text[at - 1]!) || isLonger || (mark[0] === "_" && isLetter(at + mark.length))) continue;
    return at;
  }
  return -1;
}

function linkAt(text: string, from: number): { text: string; url: string; end: number } | null {
  const [whole, label, url] =
    /^\[((?:[^[\]\\\n]|\\.|\n(?!\n)){0,1000})\]\(\s*<?([^\s<>()]*(?:\([^\s<>()]*\)[^\s<>()]*)*)>?(?:\s+"[^"]*")?\s*\)/.exec(
      text.slice(from, from + 4096),
    ) ?? [];
  return whole === undefined ? null : { text: label!, url: url!, end: from + whole.length };
}
