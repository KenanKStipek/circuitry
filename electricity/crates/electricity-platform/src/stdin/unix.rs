use std::fs::File;
use std::io;
use std::os::fd::AsFd;

pub(super) fn unbuffered() -> io::Result<File> {
    Ok(io::stdin().as_fd().try_clone_to_owned()?.into())
}
