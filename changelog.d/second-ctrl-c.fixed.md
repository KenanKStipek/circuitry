- **A second Ctrl-C ends a run at once, with nothing recorded after it.** It kills
  the `finally:` step that is still running, and then the run. On a busy machine
  electricity could still write that step's end to `--events` in between, and what
  came after it; `cof` could where steps run side by side.
