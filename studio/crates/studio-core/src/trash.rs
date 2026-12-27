//! The system's own trash, from which a person can take a file back.

use std::path::Path;

/// Moves a file to the trash. A link goes itself, not what it leads to. When it fails, the file is
/// where it was.
pub fn put(path: &Path) -> Result<(), String> {
    system::put(path)
        .map_err(|error| format!("Can’t move {} to the trash: {error}", path.display()))
}

#[cfg(target_os = "macos")]
mod system {
    use std::path::Path;

    use objc2_foundation::{NSFileManager, NSString, NSURL};

    pub fn put(path: &Path) -> Result<(), String> {
        let path = path.to_str().ok_or("its name isn’t UTF-8 text")?;
        let url = NSURL::fileURLWithPath_isDirectory(&NSString::from_str(path), false);
        NSFileManager::defaultManager()
            .trashItemAtURL_resultingItemURL_error(&url, None)
            .map_err(|error| error.localizedDescription().to_string())
    }
}

#[cfg(target_os = "linux")]
mod system {
    use std::path::Path;

    use gio::prelude::FileExt;

    pub fn put(path: &Path) -> Result<(), String> {
        gio::File::for_path(path)
            .trash(gio::Cancellable::NONE)
            .map_err(|error| error.to_string())
    }
}

#[cfg(windows)]
mod system {
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;

    use windows_sys::Win32::UI::Shell::{
        FO_DELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT,
        FOF_WANTNUKEWARNING, SHFILEOPSTRUCTW, SHFileOperationW,
    };

    pub fn put(path: &Path) -> Result<(), String> {
        // A list of paths: each one ends with a zero, and so does the list.
        let from: Vec<u16> = path.as_os_str().encode_wide().chain([0, 0]).collect();
        // Windows asks before it deletes something that the trash has no room for.
        let flags =
            FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_WANTNUKEWARNING | FOF_SILENT | FOF_NOERRORUI;
        let mut operation = SHFILEOPSTRUCTW {
            wFunc: FO_DELETE,
            pFrom: from.as_ptr(),
            fFlags: flags as u16,
            ..Default::default()
        };
        // SAFETY: `from` is a list as it has to be, and lives until the call is over.
        let error = unsafe { SHFileOperationW(&mut operation) };
        match error {
            0 if operation.fAnyOperationsAborted == 0 => Ok(()),
            0 => Err("it was cancelled".to_string()),
            error => Err(format!("error {error:#x}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Only where the trash is nobody's: CI sets the variable.
    #[test]
    fn a_file_goes_to_the_systems_trash() {
        if std::env::var_os("CI").is_none() {
            return;
        }
        // Linux has no trash for a temporary folder, but always one for the home folder.
        let folder = tempfile::tempdir_in(std::env::home_dir().unwrap()).unwrap();
        let file = folder.path().join("a theme.toml");
        std::fs::write(&file, "base = \"nord\"\n").unwrap();
        put(&file).unwrap();
        assert!(!file.exists());
        let error = put(&file).unwrap_err();
        assert!(error.contains("a theme.toml"), "{error}");
    }
}
