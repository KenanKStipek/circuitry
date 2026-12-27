import { Button as Base } from "@ui-sdk/solid/button";
import type { ComponentProps } from "solid-js";

/** UI SDK's Button's props: a native button's, with `onClick`, `type`, `disabled` and `render`. */
export type ButtonProps = ComponentProps<typeof Base>;

/**
 * UI SDK's Button, which renders a native `<button type="button">`. Its look is the classes it's
 * given, like `class="btn btn-primary"`. An `onClick` that returns a Promise keeps it pending
 * (`aria-busy`, `data-pending`) until the Promise settles, so a second press does nothing meanwhile.
 */
export function Button(props: ButtonProps) {
  return <Base {...props} />;
}
