use std::io;
use std::path::Path;

/// A console has other ways for keys and for its size, so nothing is drawn on one yet.
#[derive(Debug, Default)]
pub struct Screen {}

impl Screen {
    /// None: no form can be drawn.
    pub fn size_of_terminal() -> Option<(u16, u16)> {
        None
    }

    pub fn is_taken(&self) -> bool {
        false
    }

    pub fn take(&mut self, _first: &str) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }

    pub fn draw(&mut self, _lines: Vec<String>, _is_whole: bool) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }

    pub fn put_back(&mut self) {}

    pub fn lend(&mut self) {}

    pub fn lose(&mut self) {}

    pub fn write(&self, _text: &str) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }

    pub fn pause_program(&mut self) {}

    pub fn an_editor_runs(&self, _pid: u32, _folder: &Path) {}

    pub fn ask_to_end(&self, _editor: u32) {}

    pub fn no_editor_runs(&self, _was_ended: bool) {}

    pub fn is_typed(&self) -> bool {
        false
    }
}

pub fn put_back_at_the_end() {}
