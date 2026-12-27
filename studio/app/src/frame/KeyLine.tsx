import { For, Show } from "solid-js";
import { keyLineCommands, pressOf, runCommand, type Command } from "../commands/commands";
import { showKeys } from "../commands/keys";
import { Button } from "../kit/button";
import { useStudio } from "../studio";

/** The last line: what the keys do on this screen. Each can be clicked too. */
export function KeyLine() {
  const studio = useStudio();
  // What has no room is left out from the right on, but not the palette: it has all of that.
  const isAtEnd = ({ id, keyLine }: Command) => keyLine === "end" || (studio.narrow() && id === "palette.open");
  const at = (end: boolean) => keyLineCommands(studio).filter((command) => isAtEnd(command) === end);
  const keys = (command: Command) => <kbd>{showKeys(command.keys ?? "", studio.info.platform)}</kbd>;
  const entry = (command: Command) => (
    <Show
      when={command.run}
      fallback={
        <span>
          {keys(command)}
          {command.name}
        </span>
      }
    >
      <Button data-press={pressOf(command)} onClick={() => runCommand(command.id, studio)}>
        {keys(command)}
        {command.name}
      </Button>
    </Show>
  );
  return (
    <footer class="keys" aria-label="Keys">
      <div class="keys-here">
        <For each={at(false)}>{entry}</For>
      </div>
      <For each={at(true)}>{entry}</For>
    </footer>
  );
}
