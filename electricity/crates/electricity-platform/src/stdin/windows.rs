use std::fs::File;
use std::io;
use std::os::windows::io::AsHandle;

pub(super) fn unbuffered() -> io::Result<File> {
    Ok(io::stdin().as_handle().try_clone_to_owned()?.into())
}
