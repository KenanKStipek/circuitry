import { createMemo, For, Show } from "solid-js";
import { Pane } from "../frame/Pane";
import { Button } from "../kit/button";
import { ColorField } from "../kit/color-field";
import { useStudio } from "../studio";
import { weakRoles, type Weak } from "./contrast";
import { OSI_ROLES, roleName, STUDIO_ROLES } from "./roles";

/** The colors of the theme that is shown. Those of one's own can be changed here. */
export function ColorsPane() {
  const studio = useStudio();
  const theme = () => studio.shownTheme();
  const isEdited = () => studio.own.edited() === theme().name;
  return (
    <Pane title="Colors" about={isEdited() ? `${theme().title}, edited` : theme().title}>
      <Show when={theme().own} fallback={<ColorList />}>
        <Changing />
      </Show>
    </Pane>
  );
}

function ColorList() {
  const studio = useStudio();
  const colors = () => studio.shownTheme().colors;
  return (
    <>
      <h3 class="sub">What each one means</h3>
      <dl class="colors">
        <For each={STUDIO_ROLES}>
          {([role, meaning]) => (
            <div>
              <dt>{meaning}</dt>
              <dd>{colors()[role]}</dd>
              <i style={{ "background-color": colors()[role] }} />
            </div>
          )}
        </For>
      </dl>
      <p class="muted colors-hint">Make a copy to change them. Then click a color to pick another; the window follows at once.</p>
    </>
  );
}

function Changing() {
  const studio = useStudio();
  const { own } = studio;
  const theme = () => studio.shownTheme();
  const isEdited = () => own.edited() === theme().name;
  // Every row asks for it, and it takes a few milliseconds: only for other colors.
  const colors = createMemo(() => theme().colors);
  const weak = createMemo(() => new Map(weakRoles(colors()).map((role) => [role.role as string, role])));
  const rows = (roles: [string, string][]) => (
    <For each={roles}>{([role]) => <RoleRow role={role} weak={weak().get(role)} />}</For>
  );
  return (
    <>
      <DiskBar />
      <h3 class="sub">What each one means</h3>
      <div class="role-rows">{rows(STUDIO_ROLES)}</div>
      <details class="role-more">
        <summary>Only in osi</summary>
        <div class="role-rows">{rows(OSI_ROLES)}</div>
      </details>
      <div class="pane-actions staying">
        <Button class="btn btn-primary" data-press="off" disabled={!isEdited()} onClick={() => own.save()}>
          Save
        </Button>
        <Show
          when={isEdited()}
          fallback={
            <>
              <Button class="btn btn-outline" onClick={() => studio.renameTheme()}>
                Rename…
              </Button>
              <Button class="btn btn-outline" onClick={() => own.askDelete(theme())}>
                Delete…
              </Button>
            </>
          }
        >
          <Button class="btn btn-outline" data-press="off" onClick={() => own.discard()}>
            Discard the Changes
          </Button>
        </Show>
      </div>
    </>
  );
}

/** Another program wrote the file while it is being changed here. */
function DiskBar() {
  const { own } = useStudio();
  const isGone = () => own.onDisk() === "gone";
  return (
    <Show when={own.onDisk() !== "same"}>
      <div class="disk-bar" role="alert">
        <p>
          The file of <b>{own.edited()}</b> {isGone() ? "isn’t on the disk any more." : "was changed by another program."}
        </p>
        <Button class="btn btn-sm" data-press="off" onClick={() => own.discard()}>
          {isGone() ? "Give It Up" : "Reload"}
        </Button>
        <Button class="btn btn-sm btn-outline" data-press="off" onClick={() => own.keepMine()}>
          Keep Mine
        </Button>
      </div>
    </Show>
  );
}

/** One color: what it means, where it comes from, and what is wrong with it. */
function RoleRow(props: { role: string; weak: Weak | undefined }) {
  const studio = useStudio();
  const theme = () => studio.shownTheme();
  const now = () => theme().own!.roles.find(({ role }) => role === props.role)!;
  const chosen = () => studio.own.given(props.role) ?? now().color;
  const isOwn = () => now().own;
  const base = () => studio.themes().find(({ name }) => name === theme().own!.base)?.title ?? theme().own!.base;
  const change = (color: string | null) => void studio.own.setColor(theme(), props.role, color);
  return (
    <div class="role-row">
      <span class="role-name">
        {roleName(props.role)}
        <Show when={isOwn()} fallback={<Show when={now().follows}>{(role) => <small>follows {roleName(role())}</small>}</Show>}>
          <Button class="role-again" onClick={() => change(null)}>
            {now().follows ? `Follow ${roleName(now().follows!)} Again` : `As in ${base()} Again`}
          </Button>
        </Show>
      </span>
      <ColorField label={roleName(props.role)} value={chosen()} onChange={change} />
      <Show when={props.weak}>
        {(weak) => (
          <p class="role-weak">
            <span aria-hidden="true">▲ </span>
            Hard to {weak().least < 4.5 ? "see" : "read"} on {weak().on}: {rounded(weak().contrast)}, and it needs {weak().least}.{" "}
            <Show when={weak().better} fallback="No lighter or darker one is good everywhere.">
              {(better) => (
                <Button onClick={() => change(better())}>
                  Use <i style={{ "background-color": better() }} /> {better()}
                </Button>
              )}
            </Show>
          </p>
        )}
      </Show>
    </div>
  );
}

/** Never rounded up to what it needs. */
const rounded = (contrast: number) => (Math.floor(contrast * 10) / 10).toFixed(1);
