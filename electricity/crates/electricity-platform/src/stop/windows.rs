//! There are no signals here, and a program without a console gets no Ctrl+C.
//! So a run has an event with a name that its pid is enough for, and waits for
//! somebody to set it.

use std::ffi::c_void;
use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use windows_sys::Win32::Foundation::{INVALID_HANDLE_VALUE, LocalFree, WAIT_OBJECT_0};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::{
    GetTokenInformation, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER, TokenUser,
};
use windows_sys::Win32::System::Threading::{
    CreateEventW, EVENT_MODIFY_STATE, GetCurrentProcess, INFINITE, OpenEventW, OpenProcessToken,
    ResetEvent, SetEvent, WaitForMultipleObjects,
};

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

/// `Local\`: for the programs of this session.
fn name_of(pid: u32) -> Vec<u16> {
    wide(&format!(r"Local\circuitry-stop-{pid}"))
}

/// Asks the run in process *pid* to stop. An error when there is none.
pub fn request(pid: u32) -> io::Result<()> {
    // SAFETY: the name ends in a zero, and the handle that comes back is owned
    // from there on.
    unsafe {
        let event = owned(OpenEventW(EVENT_MODIFY_STATE, 0, name_of(pid).as_ptr()))?;
        done(SetEvent(event.as_raw_handle()))
    }
}

/// The requests that reach this process.
pub struct Requests {
    asked: OwnedHandle,
    enough: OwnedHandle,
}

impl Requests {
    /// From here on, [`request`] with this process's pid works for the same
    /// user, and for nobody else.
    pub fn listen() -> io::Result<Self> {
        let only_the_user = Descriptor::for_this_user()?;
        let attributes = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: only_the_user.0,
            bInheritHandle: 0,
        };
        let name = name_of(std::process::id());
        // SAFETY: the attributes and the name live through the calls. Each event
        // resets itself once somebody has waited for it.
        unsafe {
            let asked = owned(CreateEventW(&attributes, 0, 0, name.as_ptr()))?;
            // Somebody can still hold the event of an earlier process with this
            // pid, set.
            ResetEvent(asked.as_raw_handle());
            Ok(Requests {
                asked,
                enough: owned(CreateEventW(std::ptr::null(), 0, 0, std::ptr::null()))?,
            })
        }
    }

    /// Waits for the next request; `false` after [`Requests::end`].
    pub fn wait(&self) -> bool {
        let both = [self.enough.as_raw_handle(), self.asked.as_raw_handle()];
        // SAFETY: both handles are open for as long as `self` is.
        unsafe { WaitForMultipleObjects(2, both.as_ptr(), 0, INFINITE) == WAIT_OBJECT_0 + 1 }
    }

    /// Ends the [`Requests::wait`] of another thread.
    pub fn end(&self) {
        // SAFETY: as above.
        unsafe {
            SetEvent(self.enough.as_raw_handle());
        }
    }
}

/// A security descriptor, which the system allocated.
struct Descriptor(*mut c_void);

impl Descriptor {
    /// Full access for the user this process runs as, none for anybody else.
    fn for_this_user() -> io::Result<Self> {
        let rule = wide(&format!("D:P(A;;GA;;;{})", user_sid()?));
        let mut descriptor = std::ptr::null_mut();
        // SAFETY: `rule` ends in a zero, and `descriptor` is freed on drop.
        done(unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                rule.as_ptr(),
                SDDL_REVISION_1,
                &mut descriptor,
                std::ptr::null_mut(),
            )
        })?;
        Ok(Descriptor(descriptor))
    }
}

impl Drop for Descriptor {
    fn drop(&mut self) {
        // SAFETY: `ConvertString...` allocated it, for `LocalFree`.
        unsafe {
            LocalFree(self.0);
        }
    }
}

/// The user this process runs as, `S-1-5-...`.
fn user_sid() -> io::Result<String> {
    // SAFETY: the token is owned once it is there. The buffer is as large as the
    // system asked for, and aligned for what it writes into it. The text it
    // allocates is freed after it was read.
    unsafe {
        let mut token = std::ptr::null_mut();
        done(OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_QUERY,
            &mut token,
        ))?;
        let token = owned(token)?;
        let mut size = 0;
        GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            std::ptr::null_mut(),
            0,
            &mut size,
        );
        let mut buffer = vec![0u64; (size as usize).div_ceil(8)];
        done(GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            buffer.as_mut_ptr().cast(),
            size,
            &mut size,
        ))?;
        let user = &*buffer.as_ptr().cast::<TOKEN_USER>();
        let mut text = std::ptr::null_mut();
        done(ConvertSidToStringSidW(user.User.Sid, &mut text))?;
        let len = (0..).take_while(|at| *text.add(*at) != 0).count();
        let sid = String::from_utf16_lossy(std::slice::from_raw_parts(text, len));
        LocalFree(text.cast());
        Ok(sid)
    }
}

/// *handle*, closed when it goes out of scope; the last error for none.
///
/// # Safety
/// *handle* is the caller's own, or none.
unsafe fn owned(handle: *mut c_void) -> io::Result<OwnedHandle> {
    if handle.is_null() || handle == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the caller's promise.
    Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
}

fn done(result: i32) -> io::Result<()> {
    match result {
        0 => Err(io::Error::last_os_error()),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_reaches_the_process_it_names() {
        let requests = Requests::listen().unwrap();
        request(std::process::id()).unwrap();
        assert!(requests.wait());
        std::thread::scope(|scope| {
            let waiting = scope.spawn(|| requests.wait());
            requests.end();
            assert!(!waiting.join().unwrap());
        });
        drop(requests);
        assert!(request(std::process::id()).is_err());
    }
}
