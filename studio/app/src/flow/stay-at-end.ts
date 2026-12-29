import { createEffect } from "solid-js";

/** Closer to the end than this is at the end, in pixels. */
const NEAR = 24;

/**
 * A `ref` for what grows. What scrolls around it stays at its end while `changes` does, as long as somebody is
 * there: who reads further up keeps the place. Nothing moves while it is null.
 */
export function stayAtEnd(changes: () => unknown): (element: HTMLElement) => void {
  let element: HTMLElement | undefined;
  let scroller: HTMLElement | null | undefined;
  let isAtEnd = true;
  const onScroll = () => {
    if (scroller) isAtEnd = scroller.scrollHeight - scroller.scrollTop - scroller.clientHeight < NEAR;
  };
  createEffect(changes, (now) => {
    if (now === null) return;
    if (!scroller) {
      // It is only there once the element is on the page.
      scroller = element?.closest<HTMLElement>(".tab-scroll, .try-reply, .pane-inside");
      scroller?.addEventListener("scroll", onScroll, { passive: true });
    }
    if (scroller && isAtEnd) scroller.scrollTop = scroller.scrollHeight;
  });
  return (own) => (element = own);
}
