import { For } from "solid-js";
import { Dialog } from "../kit/dialog";
import { SCREEN_NAMES, useStudio } from "../studio";
import { COMMANDS, type Command } from "./commands";
import { showKeys } from "./keys";

/** Every key there is, everywhere first and then screen by screen. */
export function HelpSheet() {
  const studio = useStudio();
  const groups = () => {
    const screens = [undefined, ...new Set(COMMANDS.flatMap((command) => command.screen ?? []))];
    return screens.map((screen) => ({
      title: screen ? `In ${SCREEN_NAMES[screen]}` : "Everywhere",
      commands: COMMANDS.filter((command) => command.screen === screen && command.keys),
    }));
  };
  const row = (command: Command) => (
    <div>
      <dt>
        <kbd>{showKeys(command.keys ?? "", studio.info.platform)}</kbd>
      </dt>
      <dd>{command.name}</dd>
    </div>
  );
  return (
    <Dialog open={studio.helpOpen()} onClose={() => studio.setHelpOpen(false)} title="Help" class="help">
      <div class="help-groups">
        <For each={groups()}>
          {(group) => (
            <section>
              <h3 class="sub">{group.title}</h3>
              <dl>
                <For each={group.commands}>{row}</For>
              </dl>
            </section>
          )}
        </For>
      </div>
      <p class="muted">Circuitry Studio {studio.info.version}</p>
    </Dialog>
  );
}
