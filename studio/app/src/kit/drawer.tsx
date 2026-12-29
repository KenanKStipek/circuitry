import { Drawer as Root, DrawerBackdrop, DrawerContent, DrawerTitle } from "@ui-sdk/solid/drawer";
import type { JSX } from "@solidjs/web";

export type DrawerProps = {
  /** Whether it's open. The app keeps this, and closes it in `onClose`. */
  open: boolean;
  /** The person closed it: with Escape, a press outside it, or a swipe. */
  onClose: () => void;
  /** Its title, which names it for screen readers. */
  title: JSX.Element;
  /** What has the focus at first; nothing said, the first that can have it. */
  initialFocus?: () => HTMLElement | null;
  /** What has the focus once it's closed, if not what had it before. */
  focusAfter?: () => HTMLElement | null;
  /** Adds to the sheet's own classes. */
  class?: string;
  children?: JSX.Element;
};

/**
 * A sheet from the window's left edge: UI SDK's Drawer, looking like a pane. Focus moves into it
 * and stays there, and Escape or a press outside closes it.
 */
export function Drawer(props: DrawerProps) {
  return (
    <Root open={props.open} onOpenChange={(open) => !open && props.onClose()} side="start">
      <DrawerBackdrop class="kit-backdrop" />
      <DrawerContent
        class={props.class ? `kit-drawer ${props.class}` : "kit-drawer"}
        initialFocus={props.initialFocus ?? "auto"}
        finalFocus={props.focusAfter ?? "trigger"}
      >
        <DrawerTitle class="sr-only">{props.title}</DrawerTitle>
        {props.children}
      </DrawerContent>
    </Root>
  );
}
