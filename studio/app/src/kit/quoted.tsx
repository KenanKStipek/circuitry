/** What can't be seen, or turns the text after it around. U+2800 is a sign without any dots. */
const HIDDEN = /[\p{Cc}\p{Cf}\p{Zl}\p{Zp}\p{Bidi_Control}\p{Default_Ignorable_Code_Point}\u2800]/gu;

/** A text of a document as it is, with a name for what nobody would see: `a\u{202e}b`. */
export const visible = (text: string) => text.replaceAll(HIDDEN, (sign) => `\\u{${sign.codePointAt(0)!.toString(16)}}`);

/** What an engine says in several lines, in one. */
export const inOneLine = (text: string) => text.trim().replace(/\s*\n\s*(- )?/g, " ");

/** What one sees as one sign: an emoji can have several characters. */
const SIGNS = new Intl.Segmenter();

/** Its beginning and its end, `…` between them, if it has more than so many signs. */
export function shortened(text: string, most: number): string {
  const signs = Array.from(SIGNS.segment(text), ({ segment }) => segment);
  if (signs.length <= most) return text;
  const side = Math.floor((most - 1) / 2);
  return `${signs.slice(0, side).join("")}…${signs.slice(-side).join("")}`;
}

/** So long a name can be in a sentence. */
const MOST = 80;

/**
 * A text of a document inside a sentence of the page's own. It can't turn the sentence around, and a very long
 * one is shortened in the middle, with the whole in its tooltip.
 */
export function Quoted(props: { text: string; most?: number }) {
  const short = () => shortened(props.text, props.most ?? MOST);
  return <bdi title={short() === props.text ? undefined : visible(props.text)}>{visible(short())}</bdi>;
}
