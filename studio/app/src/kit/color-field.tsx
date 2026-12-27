import {
  ColorPicker,
  ColorPickerArea,
  ColorPickerAreaThumb,
  ColorPickerSlider,
  ColorPickerSliderThumb,
} from "@ui-sdk/solid/color-picker";
import { Popover, PopoverContent, PopoverTrigger } from "@ui-sdk/solid/popover";

export type ColorFieldProps = {
  /** What the color is for: it names the field. */
  label: string;
  /** `#rrggbb` */
  value: string;
  /** Called with every change, also while the mouse drags. */
  onChange: (color: string) => void;
};

const HEX = /^#?([\da-f]{6})$/i;

/** A color as text, and a button in that color which opens a picker beside it. */
export function ColorField(props: ColorFieldProps) {
  return (
    <span class="color-field">
      <input
        class="color-text"
        aria-label={props.label}
        value={props.value}
        maxlength="7"
        autocomplete="off"
        spellcheck="false"
        onInput={(event) => {
          const [, digits] = HEX.exec(event.currentTarget.value.trim()) ?? [];
          if (digits) props.onChange(`#${digits.toLowerCase()}`);
        }}
        // Half a color is none.
        onBlur={(event) => (event.currentTarget.value = props.value)}
      />
      <Popover>
        <PopoverTrigger class="color-swatch" aria-label={`Pick a color: ${props.label}`}>
          <i style={{ "background-color": props.value }} />
        </PopoverTrigger>
        <PopoverContent class="color-popover" side="left" aria-label={props.label}>
          <ColorPicker value={props.value} onValueChange={(color) => props.onChange(color)}>
            <ColorPickerArea class="color-area">
              <ColorPickerAreaThumb class="color-thumb" />
            </ColorPickerArea>
            <ColorPickerSlider class="color-slider">
              <ColorPickerSliderThumb class="color-thumb" />
            </ColorPickerSlider>
          </ColorPicker>
        </PopoverContent>
      </Popover>
    </span>
  );
}
