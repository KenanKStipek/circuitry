import { Pane } from "../frame/Pane";
import { Button } from "../kit/button";
import { SCREEN_NAMES, useStudio, type Tab } from "../studio";

/** Why there is nothing on each screen, in one sentence. */
const NOTHING: Record<Tab, string> = {
  runs: "There are no runs yet.",
  write: "No document is open.",
  flow: "There is no run to follow yet.",
  store: "No run has written anything yet.",
  compare: "There are no two runs to compare yet.",
};

/** A screen with nothing on it: one sentence, and the one thing to do about it. */
export function EmptyScreen(props: { tab: Tab }) {
  const studio = useStudio();
  return (
    <Pane title={SCREEN_NAMES[props.tab]} active>
      <div class="empty">
        <p>{NOTHING[props.tab]}</p>
        <Button class="btn btn-primary" onClick={() => studio.openFolder()}>
          {studio.folder() ? "Open Another Folder…" : "Open a Folder to Begin…"}
        </Button>
      </div>
    </Pane>
  );
}
