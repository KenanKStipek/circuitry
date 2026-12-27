import type { Colors } from "../core/core";

/** What the colors that the Studio uses mean, in the order of the list. */
export const STUDIO_ROLES: [keyof Colors, string][] = [
  ["background", "Background"],
  ["bg_inset", "Bars"],
  ["bg_surface", "Raised"],
  ["selection_bg", "Selection"],
  ["selection_fg", "Selected text"],
  ["text", "Text"],
  ["fg_muted", "Labels"],
  ["dim", "Not yet, skipped"],
  ["border", "Border"],
  ["border_focused", "Border in focus"],
  ["accent_primary", "Running, keys"],
  ["accent_secondary", "Decisions, loops"],
  ["status_done", "Done"],
  ["error", "Failed"],
  ["warning", "Warning"],
  ["status_info", "Reports"],
];

/** And of those that only osi uses. */
export const OSI_ROLES: [string, string][] = [
  ["on_accent", "Text on a status color"],
  ["highlight", "Behind what changed"],
  ["statusbar_bg", "Top line"],
  ["statusbar_fg", "Text of the top line"],
  ["keyhint_key", "Keys"],
  ["keyhint_desc", "What a key does"],
  ["token_in", "Tokens in"],
  ["token_out", "Tokens out"],
  ["status_pending", "Not yet"],
  ["status_running", "Running"],
  ["status_failed", "Failed step"],
  ["status_failed_handled", "Failed and handled"],
  ["status_skipped", "Skipped"],
  ["status_cancelled", "Cancelled"],
  ["status_aborted", "Aborted"],
  ["icon_trace_ok", "Done, in a trace"],
  ["icon_trace_failed", "Failed, in a trace"],
  ["icon_trace_cancelled", "Cancelled, in a trace"],
];

const NAMES = new Map<string, string>([...STUDIO_ROLES, ...OSI_ROLES]);

/** What a role is called in the list. */
export const roleName = (role: string) => NAMES.get(role) ?? role;
