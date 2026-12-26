import { For, Show } from "solid-js";
import { keyLineCommands, pressOf, type Command } from "../commands/commands";
import { showKeys } from "../commands/keys";
import { Button } from "../kit/button";
import { useStudio } from "../studio";

/** The last line: what the keys do on this screen. Each can be clicked too. */
export function KeyLine() {
  const studio = useStudio();
  const at = (end: boolean) => keyLineCommands(studio).filter((command) => (command.keyLine === "end") === end);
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
      {(run) => (
        <Button data-press={pressOf(command)} onClick={() => run()(studio)}>
          {keys(command)}
          {command.name}
        </Button>
      )}
    </Show>
  );
  return (
    <footer class="keys" aria-label="Keys">
      <For each={at(false)}>{entry}</For>
      <span class="grow" />
      <For each={at(true)}>{entry}</For>
    </footer>
  );
}
