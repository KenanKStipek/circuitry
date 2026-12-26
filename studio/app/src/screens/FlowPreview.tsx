import type { JSX } from "@solidjs/web";
import { For, Show } from "solid-js";

/**
 * A run in the middle of its work, drawn as on the Flow screen, to see a theme by. It always shows
 * the same moment. styles.css has the colors.
 */
export function FlowPreview() {
  return (
    <svg class="flow" viewBox="0 0 900 552" role="img" aria-label="A run in this theme: some steps are done, one is running">
      <Wire d="M170 59 H226" on head="M217 53 L226 59 L217 65" />
      <Wire d="M394 92 V156" on head="M388 148 L394 157 L400 148" />
      <Wire d="M566 59 H686" head="M677 53 L686 59 L677 65" />
      <text x="404" y="124" class="label decided">
        yes
      </text>
      <text x="612" y="50" class="label">
        no
      </text>
      <Step x={20} y={28} width={150} name="goal" note="yield" status="done" />
      <Decision x={230} y={26} width={336} question="Is this a bug?" note="triage · 5.4s" answer="yes" />
      <g opacity="0.55">
        <Step x={690} y={28} width={190} name="answer" note="not taken" status="waiting" />
      </g>

      <Loop y={160} height={172} name="fix" note="pass 2 of 5" passes={[2, 5]} running />
      <Wire d="M252 221 H300" on head="M291 215 L300 221 L291 227" />
      <Wire d="M506 221 H554" head="M545 215 L554 221 L545 227" />
      <Wire d="M708 254 V292 A12 12 0 0 1 696 304 H160 A12 12 0 0 1 148 292 V256" again head="M142 264 L148 255 L154 264" />
      <rect x="376" y="294" width="106" height="20" class="gap in-loop" />
      <text x="429" y="309" class="label decided middle">
        yes: again
      </text>
      <Step x={48} y={190} width={204} name="patch" note="9.2s · 5.1 kt" status="done" />
      <Step x={304} y={190} width={202} name="review" note="writing · 5.5s" status="running" selected />
      <Decision x={558} y={188} width={298} question="Ask for a change?" note="while" />
      <Wire d="M450 332 V388" head="M444 380 L450 389 L456 380" />

      <Loop y={392} height={150} name="follow_up" note="up to 3 plans" passes={[0, 3]} />
      <Decision x={44} y={424} width={276} question="What comes next?" note="reflector" />
      <rect x="352" y="426" width="516" height="62" rx="9" class="to-come" />
      <text x="610" y="462" class="note middle sans">
        the model writes these steps
      </text>
    </svg>
  );
}

function Wire(props: { d: string; head: string; on?: boolean; again?: boolean }) {
  return (
    <g class={["wire", { on: props.on, again: props.again }]}>
      <path d={props.d} />
      <path d={props.head} />
    </g>
  );
}

const SIGNS = { done: "✓", running: "●", waiting: "·" };

function Step(props: {
  x: number;
  y: number;
  width: number;
  name: string;
  note: string;
  status: keyof typeof SIGNS;
  selected?: boolean;
}) {
  return (
    <g class={["step", props.status]}>
      <Show when={props.selected}>
        <rect class="selected" x={props.x - 5} y={props.y - 5} width={props.width + 10} height={72} rx="13" />
      </Show>
      <rect class="box" x={props.x} y={props.y} width={props.width} height={62} rx="9" />
      <text class="sign" x={props.x + 14} y={props.y + 26}>
        {SIGNS[props.status]}
      </text>
      <text class="title" x={props.x + 33} y={props.y + 26}>
        {props.name}
      </text>
      <text class="note" x={props.x + 14} y={props.y + 47}>
        {props.note}
      </text>
    </g>
  );
}

function Decision(props: { x: number; y: number; width: number; question: string; note: string; answer?: string }) {
  return (
    <g class={["decision", { answered: Boolean(props.answer) }]}>
      <rect class="box" x={props.x} y={props.y} width={props.width} height={66} rx="33" />
      <text class="sign" x={props.x + 21} y={props.y + 39}>
        ◆
      </text>
      <text class="title" x={props.x + 43} y={props.y + 31}>
        {props.question}
      </text>
      <text class="note" x={props.x + 43} y={props.y + 50}>
        {props.note}
      </text>
      <Show when={props.answer}>
        {(answer) => (
          <>
            <rect class="answer" x={props.x + props.width - 66.2} y={props.y + 18} width={52.2} height={30} rx="15" />
            <text class="answer-text middle" x={props.x + props.width - 40.1} y={props.y + 38.5}>
              {answer()}
            </text>
          </>
        )}
      </Show>
    </g>
  );
}

function Loop(props: {
  y: number;
  height: number;
  name: string;
  note: string;
  passes: [number, number];
  running?: boolean;
}): JSX.Element {
  const done = () => props.passes[0];
  const all = () => props.passes[1];
  const nameWidth = () => props.name.length * 9;
  return (
    <g class={["loop", { running: props.running }]}>
      <rect class="frame" x="20" y={props.y} width="860" height={props.height} rx="11" />
      <rect class="gap" x="34" y={props.y - 10} width={nameWidth() + props.note.length * 7.6 + 46} height="20" />
      <rect class="gap" x={848 - all() * 24} y={props.y - 10} width={all() * 24 + 20} height="20" />
      <text class="sign" x="42" y={props.y + 6}>
        ⟳
      </text>
      <text class="title" x="63" y={props.y + 5.5}>
        {props.name}
      </text>
      <text class="note sans" x={71 + nameWidth()} y={props.y + 5.5}>
        {props.note}
      </text>
      <For each={Array.from({ length: all() }, (_, pass) => pass)}>
        {(pass) => (
          <path class={["pass", { gone: pass < done() }]} d={`M${858 - (all() - pass) * 24} ${props.y + 6} h17 l-4 -11 h-17 z`} />
        )}
      </For>
    </g>
  );
}
