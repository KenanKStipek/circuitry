import { Show } from "solid-js";
import { Split } from "../frame/Split";
import { EmptyScreen } from "../screens/EmptyScreen";
import { useStudio } from "../studio";
import { ValuePane } from "./ValuePane";
import { ValuesPane } from "./ValuesPane";

/** Everything that the open run has written. */
export function StoreScreen() {
  const { watching } = useStudio();
  return (
    <Show when={watching.run() !== null} fallback={<EmptyScreen tab="store" />}>
      <Split
        id="store"
        parts={[
          { name: "Store", size: 60, min: "420px", content: () => <ValuesPane /> },
          { name: "Value", size: 40, min: "300px", content: () => <ValuePane /> },
        ]}
      />
    </Show>
  );
}
