/**
 * Gives the keys to what a screen is mostly for, once it is shown. Not while a dialog is open or somebody goes
 * through the tabs with the keys, nor when something else on this screen was chosen meanwhile.
 */
export function takeFocus(element: HTMLElement) {
  const now = document.activeElement;
  const isHere = now?.closest(".pane") && element.closest("[role=tabpanel]")?.contains(now);
  // One that closes is on the page a little longer.
  if (isHere || now?.closest("[role=dialog]:not([data-ending-style])") || now?.matches("[role=tab]:focus-visible")) return;
  element.focus({ preventScroll: true });
}
