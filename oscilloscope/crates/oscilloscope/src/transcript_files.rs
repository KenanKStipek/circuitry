//! Reads which files each agent wrote or edited off its transcript, for
//! the Store's Files (`design/tui-design.md` §2.4).

use oscilloscope_core::data_store::FileCall;
use serde_json::Value;
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Seek, SeekFrom};

/// The files in each transcript as far as it has been read. A
/// transcript only grows, and only what was added is read.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct TranscriptFiles {
    read: HashMap<String, Read>,
}

#[derive(Debug, Default, Clone, PartialEq)]
struct Read {
    bytes: u64,
    /// The `write` and `edit` calls that haven't ended, by their id.
    open: HashMap<u64, (String, bool)>,
    calls: Vec<FileCall>,
}

impl TranscriptFiles {
    /// The finished `write` and `edit` calls in `transcript`, the first
    /// one first. An earlier run's calls are among them when the document
    /// names the transcript; `data_store::build_data_store` lists only
    /// those between the step's own start and its end.
    pub fn file_calls(&mut self, transcript: &str) -> Vec<FileCall> {
        let read = self.read.entry(transcript.to_string()).or_default();
        // A transcript that can't be read leaves what was read of it.
        let _ = read.go_on(transcript);
        read.calls.clone()
    }
}

impl Read {
    fn go_on(&mut self, transcript: &str) -> std::io::Result<()> {
        let len = std::fs::metadata(transcript)?.len();
        if len < self.bytes {
            *self = Read::default();
        }
        if len == self.bytes {
            return Ok(());
        }
        let mut file = std::fs::File::open(transcript)?;
        file.seek(SeekFrom::Start(self.bytes))?;
        let mut file = BufReader::new(file);
        let mut line = Vec::new();
        loop {
            line.clear();
            let bytes = file.read_until(b'\n', &mut line)?;
            // The last line is still being written until it has its end.
            if line.last() != Some(&b'\n') {
                return Ok(());
            }
            self.bytes += bytes as u64;
            if let Ok(line) = serde_json::from_slice(&line) {
                self.add(&line);
            }
        }
    }

    fn add(&mut self, line: &Value) {
        let text = |key: &str| line.get(key).and_then(Value::as_str);
        let Some(id) = line.get("id").and_then(Value::as_u64) else {
            return;
        };
        match text("type") {
            Some("tool_start") => {
                // An attempt that starts over counts its calls from 1.
                self.open.retain(|open, _| *open < id);
                let edited = match text("tool").map(str::to_ascii_lowercase).as_deref() {
                    Some("write") => false,
                    Some("edit" | "multiedit") => true,
                    _ => return,
                };
                if let Some(target) = text("target").filter(|t| !t.is_empty()) {
                    self.open.insert(id, (target.to_string(), edited));
                }
            }
            Some("tool_end") => {
                let ok = line.get("ok").and_then(Value::as_bool) == Some(true);
                let call = self.open.remove(&id).filter(|_| ok);
                if let (Some((target, edited)), Some(at)) = (call, text("t")) {
                    self.calls.push(FileCall {
                        target,
                        edited,
                        at: at.to_string(),
                    });
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn start(id: u64, tool: &str, target: &str) -> String {
        format!(
            "{{\"t\": \"2026-01-01T00:00:0{id}Z\", \"type\": \"tool_start\", \"id\": {id}, \"tool\": \"{tool}\", \"target\": \"{target}\"}}\n"
        )
    }

    fn end(id: u64, ok: bool) -> String {
        format!(
            "{{\"t\": \"2026-01-01T00:00:1{id}Z\", \"type\": \"tool_end\", \"id\": {id}, \"ok\": {ok}}}\n"
        )
    }

    #[test]
    fn finished_writes_and_edits_are_read_as_the_transcript_grows() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.jsonl");
        let name = path.to_str().unwrap();
        let mut read = TranscriptFiles::default();
        assert_eq!(read.file_calls(name), [], "a transcript not there yet");
        let mut file = std::fs::File::create(&path).unwrap();
        let first = [
            start(1, "write", "plan.md"),
            end(1, true),
            start(2, "read", "plan.md"),
            end(2, true),
            start(3, "Edit", "refused.md"),
            end(3, false),
            start(4, "Edit", "src/a.rs"),
        ];
        file.write_all(first.concat().as_bytes()).unwrap();
        let plan = FileCall {
            target: "plan.md".to_string(),
            edited: false,
            at: "2026-01-01T00:00:11Z".to_string(),
        };
        assert_eq!(read.file_calls(name), std::slice::from_ref(&plan));
        let ended = end(4, true);
        let (half, rest) = ended.split_at(20);
        file.write_all(half.as_bytes()).unwrap();
        assert_eq!(read.file_calls(name).len(), 1, "its line isn't whole yet");
        file.write_all(rest.as_bytes()).unwrap();
        let edited = FileCall {
            target: "src/a.rs".to_string(),
            edited: true,
            at: "2026-01-01T00:00:14Z".to_string(),
        };
        assert_eq!(read.file_calls(name), [plan, edited]);
        std::fs::write(&path, "").unwrap();
        assert_eq!(read.file_calls(name), [], "a transcript written anew");
    }

    #[test]
    fn a_call_an_attempt_left_open_is_not_ended_by_the_next_attempt() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.jsonl");
        let lines = [
            start(1, "read", "a"),
            end(1, true),
            start(2, "write", "lost.md"),
            start(1, "read", "a"),
            start(2, "bash", "ls"),
            end(2, true),
        ];
        std::fs::write(&path, lines.concat()).unwrap();
        let mut read = TranscriptFiles::default();
        assert_eq!(read.file_calls(path.to_str().unwrap()), []);
    }

    /// A transcript the document names is added to by every run of it.
    #[test]
    fn the_store_leaves_out_what_an_earlier_run_wrote_to_the_same_transcript() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("verify.jsonl");
        let name = path.to_str().unwrap();
        let call = |id: u64, target: &str, minute: u32| {
            [start(id, "write", target), end(id, true)]
                .concat()
                .replace("T00:00", &format!("T00:{minute:02}"))
        };
        let lines = [
            call(1, "earlier.md", 1),
            call(2, "report.md", 1),
            // The next run counts its calls from 1 again.
            call(1, "report.md", 5),
        ];
        std::fs::write(&path, lines.concat()).unwrap();
        let state = serde_json::json!({"prime": {
            "value": null,
            "meta": {"created_at": "2026-01-01T00:04:59Z", "completed_at": null},
            "verify": {"value": null, "meta": {
                "created_at": "2026-01-01T00:05:00Z",
                "completed_at": null,
                "live": {"transcript": name},
            }},
        }});
        let plan = oscilloscope_core::plan::PlanTree::empty();
        let mut model = oscilloscope_core::model::RunModel::new();
        let now = "2026-01-01T00:05:30Z";
        let rendered = oscilloscope_core::render::build(
            "do.yml",
            "cof",
            &plan,
            &mut model,
            Some(&state),
            oscilloscope_core::model::ProcessState::Running,
            31.0,
            now,
            &[],
        );
        let flat = oscilloscope_core::model::flatten_state(&state);
        let mut read = TranscriptFiles::default();
        let calls = oscilloscope_core::data_store::agent_transcripts(&flat)
            .into_iter()
            .map(|(step, transcript)| (step, read.file_calls(&transcript)))
            .collect();
        let screen = oscilloscope_core::data_store::build_data_store(
            &rendered.unfolded_rows,
            &rendered.header,
            &flat,
            &plan,
            &model,
            Some(&state),
            now,
            &calls,
            Default::default(),
        );
        assert_eq!(screen.files, ["report.md"]);
        assert_eq!(screen.files_in_all, 1);
        let row = &screen.lists[0].rows[screen.lists[0].state_rows];
        assert_eq!(row.written.as_deref(), Some("2026-01-01T00:05:11Z"));
    }
}
