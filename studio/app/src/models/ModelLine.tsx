import { Show } from "solid-js";
import type { JSX } from "@solidjs/web";
import type { RunModel } from "../core/core";
import { several } from "../drawing/words";
import { Quoted, visible } from "../kit/quoted";
import { modelName, modelPlace } from "./words";

/** Said once, before the first run that sends the prompts of a document somewhere else. It asks nothing. */
export function Leaves(props: { model: RunModel }) {
  return (
    <Show when={props.model.leaves}>
      {(leaves) => (
        <p class="model-leaves">
          <span>▲</span> {visible(leaves())}. So far this document stayed on this computer.
        </p>
      )}
    </Show>
  );
}

/** The model that a run will have, where that comes from, and a button beside it. */
export function ModelLine(props: { model: RunModel; children?: JSX.Element }) {
  return (
    <section class="model-line" aria-label="Model">
      <h3 class="model-word">Model</h3>
      <div class="model-said">
        <p>
          <b class="model-name">
            <Quoted text={modelName(props.model)} />
          </b>{" "}
          <span class="muted">
            <Quoted text={modelPlace(props.model)} />
          </span>
        </p>
        <Show when={props.model.own_steps > 0}>
          <p class="muted">
            {several(props.model.own_steps, "step")} {props.model.own_steps === 1 ? "has" : "have"} a model of{" "}
            {props.model.own_steps === 1 ? "its" : "their"} own.
          </p>
        </Show>
        <Leaves model={props.model} />
      </div>
      {props.children}
    </section>
  );
}
