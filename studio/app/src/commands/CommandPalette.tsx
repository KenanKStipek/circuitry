import { Command as Palette, CommandEmpty, CommandInput, CommandItem, CommandList } from "@ui-sdk/solid/command";
import { flush, For, Show } from "solid-js";
import { Dialog } from "../kit/dialog";
import { useStudio } from "../studio";
import { COMMANDS, isAvailable, pressOf, runCommand } from "./commands";
import { showKeys } from "./keys";

const FOLDER = "folder:";

/** Every command that can be done now, and the folders opened lately, found by typing some of their letters. */
export function CommandPalette() {
  const studio = useStudio();
  const commands = () =>
    COMMANDS.filter((command) => command.run && command.id !== "palette.open" && isAvailable(command, studio));
  const run = (id: string) => {
    studio.setPaletteOpen(false);
    // Nothing else can be started before the palette is closed.
    flush();
    if (id.startsWith(FOLDER)) studio.openRecentFolder(id.slice(FOLDER.length));
    else runCommand(id, studio);
  };
  return (
    <Dialog open={studio.paletteOpen()} onClose={() => studio.setPaletteOpen(false)} title="Commands" class="palette">
      <Palette onAction={run}>
        <CommandInput class="palette-input" aria-label="Find a command" placeholder="Find a command…" />
        <CommandEmpty class="palette-empty">No command has these letters.</CommandEmpty>
        <CommandList class="palette-list">
          <For each={commands()}>
            {(command) => (
              <CommandItem class="palette-item" value={command.id} label={command.name} data-press={pressOf(command) ?? ""}>
                <span>{command.name}</span>
                <Show when={command.keys}>{(keys) => <kbd>{showKeys(keys(), studio.info.platform)}</kbd>}</Show>
              </CommandItem>
            )}
          </For>
          <For each={studio.recentFolders()}>
            {(path) => (
              <CommandItem class="palette-item" value={FOLDER + path} label={`Open ${path}`} data-press="">
                Open {path}
              </CommandItem>
            )}
          </For>
        </CommandList>
      </Palette>
    </Dialog>
  );
}
