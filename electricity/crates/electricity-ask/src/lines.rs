//! The lines that answer the questions of a run, from stdin or another stream
//! (`ask/lines.py`).
//!
//! One thread reads for the whole run, one line for each question, in the order
//! in which they are asked. It reads nothing before the first of them, and never
//! more than the line that is needed, byte by byte: the rest stays for whoever
//! reads the stream next.

use std::cell::{Cell, OnceCell};
use std::sync::mpsc;
use tokio::sync::oneshot;

pub const MAX_LINE_BYTES: usize = 1024 * 1024;
const BYTE_ORDER_MARK: &[u8] = b"\xef\xbb\xbf";

/// A line, None at the end of the stream, or why there is no line.
type Line = Result<Option<String>, String>;

/// The stream's next byte, or None at its end. It may block.
type ReadByte = Box<dyn FnMut() -> Result<Option<u8>, String> + Send>;

pub struct Lines {
    /// Until the first question.
    stream: Cell<Option<Stream>>,
    asked: OnceCell<mpsc::Sender<oneshot::Sender<Line>>>,
}

impl std::fmt::Debug for Lines {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Lines")
    }
}

impl Lines {
    pub fn new(read_byte: impl FnMut() -> Result<Option<u8>, String> + Send + 'static) -> Self {
        Lines {
            stream: Cell::new(Some(Stream::new(Box::new(read_byte)))),
            asked: OnceCell::new(),
        }
    }

    /// The next line without its line break, or None after the last one.
    ///
    /// # Errors
    ///
    /// Why the line can't be taken; it isn't given again.
    pub async fn next(&self) -> Line {
        let (tell, told) = oneshot::channel();
        // The thread lives as long as `self.asked`.
        let _ = self.asked.get_or_init(|| self.start()).send(tell);
        told.await.unwrap_or(Ok(None))
    }

    fn start(&self) -> mpsc::Sender<oneshot::Sender<Line>> {
        let (ask, asked) = mpsc::channel::<oneshot::Sender<Line>>();
        if let Some(mut stream) = self.stream.take() {
            std::thread::spawn(move || {
                for tell in asked {
                    // Nobody waits for it any more only after a stop.
                    let _ = tell.send(stream.next());
                }
            });
        }
        ask
    }
}

struct Stream {
    read_byte: ReadByte,
    is_first: bool,
    has_ended: bool,
    /// If the rest of a line that was too long is still there.
    is_inside_a_line: bool,
}

impl Stream {
    fn new(read_byte: ReadByte) -> Self {
        Stream {
            read_byte,
            is_first: true,
            has_ended: false,
            is_inside_a_line: false,
        }
    }

    fn next(&mut self) -> Line {
        while self.is_inside_a_line {
            self.is_inside_a_line = self.byte_of_the_line()?.is_some();
        }
        let mut line = Vec::new();
        while let Some(byte) = self.byte_of_the_line()? {
            line.push(byte);
            if line.len() > MAX_LINE_BYTES {
                self.is_inside_a_line = true;
                return Err("it is longer than 1 MiB".to_string());
            }
        }
        if std::mem::take(&mut self.is_first) && line.starts_with(BYTE_ORDER_MARK) {
            line.drain(..BYTE_ORDER_MARK.len());
        }
        if self.has_ended && line.is_empty() {
            return Ok(None);
        }
        if line.ends_with(b"\r") {
            line.pop();
        }
        match String::from_utf8(line) {
            Ok(line) => Ok(Some(line)),
            Err(_) => Err("it isn't UTF-8 text".to_string()),
        }
    }

    /// None at the line's end, which can be that of the stream.
    fn byte_of_the_line(&mut self) -> Result<Option<u8>, String> {
        if self.has_ended {
            return Ok(None);
        }
        let byte = (self.read_byte)()?;
        self.has_ended = byte.is_none();
        Ok(byte.filter(|byte| *byte != b'\n'))
    }
}
