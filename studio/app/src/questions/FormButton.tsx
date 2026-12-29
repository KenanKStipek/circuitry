import { Button, type ButtonProps } from "../kit/button";

/** A button of a form: WebKit on macOS goes to one with Tab only if it says so itself. */
export function FormButton(props: ButtonProps) {
  return <Button tabindex="0" {...props} />;
}
