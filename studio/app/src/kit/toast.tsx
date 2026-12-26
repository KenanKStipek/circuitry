import { Toast, ToastClose, ToastDescription, ToastRegion, ToastTitle } from "@ui-sdk/solid/toast";

/** Tells the person that something happened, without taking the focus: `toast.error("Can't save")`. `<Toasts />` must be on the page. */
export { toast } from "@ui-sdk/solid/toast";

/**
 * Where every `toast()` shows: UI SDK's ToastRegion, at the bottom of the window, in the theme's
 * colors. Render it once. Screen readers hear each toast once; F6 moves the focus to the newest.
 */
export function Toasts() {
  return (
    <ToastRegion class="kit-toasts" aria-label="Notifications" side="bottom" align="end" expanded>
      {() => (
        <Toast class="kit-toast">
          <div class="kit-toast-text">
            <ToastTitle class="kit-toast-title" />
            <ToastDescription />
          </div>
          <ToastClose class="btn btn-ghost btn-sm">Dismiss</ToastClose>
        </Toast>
      )}
    </ToastRegion>
  );
}
