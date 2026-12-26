import type { Box } from "./blocks";
import type { TextStyle } from "./measure";

// Where the words are in a box. The layout keeps room for them, the component puts them there.

/** More passes than this are only said, not drawn. */
export const MOST_PASS_MARKS = 8;
export const PASS_MARK = 24;

export const HEAD_START = 43;
/** Between a frame's title and its note. */
export const HEAD_GAP = 9;
/** Neither of them gets more room than this. */
export const HEAD_WIDEST = 320;
/** Kept free after them, for a wire that comes from above. */
export const HEAD_END = 90;
export const QUESTION_START = 43;
/** Room for the answer, up to `done`, at the end of a question. */
export const QUESTION_END = 86;
export const QUESTION_WIDEST = 400;

export const titleStyle = (box: Pick<Box, "shape" | "written">): TextStyle =>
  box.shape === "question" ? "question" : box.shape === "frame" ? "frame" : box.written ? "small" : "title";

export const marksWidth = ({ passes }: Pick<Box, "passes">) =>
  passes !== undefined && passes <= MOST_PASS_MARKS ? passes * PASS_MARK + 20 : 0;

/** How wide the line below the title may be. */
export const lineRoom = (box: Pick<Box, "shape" | "width">) => (box.shape === "question" ? textRoom(box) : box.width - 28);

/** How wide an answer may be, in its pill of 24 more. */
export const ANSWER_ROOM = QUESTION_END - 14 - 24 - 6;

/** How wide a title may be, or a frame's title and note together. */
export function textRoom(box: Pick<Box, "shape" | "width" | "passes">): number {
  if (box.shape === "question") return box.width - QUESTION_START - QUESTION_END;
  if (box.shape === "frame") return Math.max(box.width - HEAD_START - marksWidth(box) - HEAD_END, 40);
  return box.width - 33 - 14;
}
