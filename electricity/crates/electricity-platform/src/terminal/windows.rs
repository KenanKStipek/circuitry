use std::io;
use std::sync::mpsc::{Receiver, TryRecvError, channel};

/// Of this process's console, which can't say if a line is there: a thread waits for
/// it. The one that was asked for while a question was shown answers the next one.
#[derive(Debug, Default)]
pub struct TypedLines {
    coming: Option<Receiver<io::Result<String>>>,
    there: Option<io::Result<String>>,
}

impl TypedLines {
    pub fn are_ours(&self) -> bool {
        true
    }

    pub fn has_line(&mut self) -> bool {
        if self.read.is_some() {
            return true;
        }
        let coming = self.coming.get_or_insert_with(|| {
            let (tell, told) = channel();
            std::thread::spawn(move || {
                let mut line = String::new();
                let read = io::stdin().read_line(&mut line);
                // Nobody waits for it any more if the run has ended.
                let _ = tell.send(read.map(|_| line));
            });
            told
        });
        match coming.try_recv() {
            Ok(line) => self.read = Some(line),
            Err(TryRecvError::Empty) => return false,
            Err(TryRecvError::Disconnected) => {
                self.read = Some(Err(io::ErrorKind::BrokenPipe.into()));
            }
        }
        self.coming = None;
        true
    }

    pub fn line(&mut self) -> io::Result<Option<Vec<u8>>> {
        let line = self.read.take().unwrap_or_else(|| Ok(String::new()))?;
        Ok((!line.is_empty()).then(|| line.into_bytes()))
    }

    pub fn discard(&mut self) {
        self.read = None;
    }
}
