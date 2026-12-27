import { Dialog as Root, DialogBackdrop, DialogContent, DialogTitle } from "@ui-sdk/solid/dialog";
import type { JSX } from "@solidjs/web";

export type DialogProps = {
  /** Whether it's open. The app keeps this, and closes it in `onClose`. */
  open: boolean;
  /** The person closed it: with Escape, or a press outside it. */
  onClose: () => void;
  /** Its title, which names it for screen readers. */
  title: JSX.Element;
  /** What has the focus at first; nothing said, the first that can have it. */
  initialFocus?: () => HTMLElement | null;
  /** Adds to the box's own classes. */
  class?: string;
  children?: JSX.Element;
};

/**
 * A modal dialog: UI SDK's Dialog, with its title in its border, as a pane has it. Focus moves into
 * it and stays there, the page behind can't be used, and Escape or a press outside closes it.
 */
export function Dialog(props: DialogProps) {
  return (
    <Root open={props.open} onOpenChange={(open) => !open && props.onClose()}>
      <DialogBackdrop class="kit-backdrop" />
      <DialogContent class={props.class ? `kit-dialog ${props.class}` : "kit-dialog"} initialFocus={props.initialFocus ?? "auto"}>
        <DialogTitle class="pane-title">{props.title}</DialogTitle>
        {props.children}
      </DialogContent>
    </Root>
  );
}
