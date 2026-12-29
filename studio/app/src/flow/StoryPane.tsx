import { For, Show } from "solid-js";
import { Pane } from "../frame/Pane";
import { Button } from "../kit/button";
import { useStudio } from "../studio";
import { placeOfStory, type StoryLine } from "./places";
import { stayAtEnd } from "./stay-at-end";

const STORY_SIGNS: Record<StoryLine["sign"], string> = {
  start: "■",
  end: "■",
  decision: "◆",
  loop: "⟳",
  plan: "◆",
  failed: "✗",
  handled: "✗",
  report: "▸",
  warning: "▲",
  question: "?",
};

/** What was worth telling of the run. A line leads to the step it is about. */
export function StoryPane(props: { onPlan: (id: string | null) => void }) {
  const { watching } = useStudio();
  const placeOf = (line: StoryLine) => placeOfStory(watching.run()!, watching.document()?.outline, line);
  const go = (line: StoryLine) => {
    const place = placeOf(line);
    if (!place) return;
    props.onPlan(place.plan ?? null);
    watching.select(place.step, place.row);
  };
  const content = (line: StoryLine) => (
    <>
      <span class="muted">{line.clock}</span> <span class="story-sign">{STORY_SIGNS[line.sign]}</span> {line.text}
    </>
  );
  return (
    <Pane title="Story" about="Decisions and Failures">
      <ol class="story" ref={stayAtEnd(() => watching.run()?.story.length ?? null)}>
        <For each={watching.run()?.story ?? []} keyed={(line) => line.id}>
          {(line) => (
            <li class={`story-${line().sign}`}>
              <Show when={placeOf(line()) !== null} fallback={<span class="story-line">{content(line())}</span>}>
                <Button class="story-line" title={line().text} onClick={() => go(line())}>
                  {content(line())}
                </Button>
              </Show>
            </li>
          )}
        </For>
      </ol>
    </Pane>
  );
}
