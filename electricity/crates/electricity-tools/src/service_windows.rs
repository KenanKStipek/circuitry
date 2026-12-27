//! What `service` asks of Windows. A service is in a job object, as every
//! program that a tool starts is, so it ends with the run that started it.

use super::imp::runtime_error;
use crate::{CheckResult, ToolError};
use electricity_platform::process as platform;
use std::io;

/// When the machine was started, in seconds since 1970.
pub(super) fn boot_time() -> Result<i64, ToolError> {
    Ok(chrono::Utc::now().timestamp() - platform::seconds_since_boot() as i64)
}

pub(super) fn process_start_time(pid: u32) -> Result<Option<String>, ToolError> {
    platform::start_time(pid).map_err(|err| {
        runtime_error(format!(
            "service: cannot read the start time of pid {pid}: {err}"
        ))
    })
}

pub(super) fn group_exists(pgid: u32) -> bool {
    platform::group_is_running(pgid)
}

/// There is nothing here that asks a program without a window to end, so it is
/// ended.
pub(super) const ENDINGS: &[(i32, &str)] = &[(9, "SIGKILL")];

/// What came of [`end_group`].
#[allow(dead_code)] // (Only a Unix knows the other two.)
pub(super) enum Sent {
    Yes,
    Gone,
    Refused,
}

pub(super) fn end_group(pgid: u32, _signal: i32) -> Sent {
    platform::kill_own_group(pgid);
    Sent::Yes
}

/// After a service started: with a job that another run can end it by.
pub(super) fn started(pid: u32) -> io::Result<()> {
    platform::started_as_service(pid)
}

/// What a message says of a port whose holder can't be told.
pub(super) const HOW_TO_SEE_HOLDERS: &str = "";

/// The pids that listen on *port*.
pub(super) fn listeners(port: i64) -> Vec<i64> {
    let port = u16::try_from(port).unwrap_or_default();
    platform::listeners(port)
        .into_iter()
        .map(i64::from)
        .collect()
}

/// Whoever holds a port: its program. The system tells no more about another
/// process.
pub(super) struct Described {
    pub(super) command: Option<String>,
    pub(super) cwd: Option<String>,
    pub(super) pgid: Option<i64>,
}

pub(super) fn describe(pid: i64) -> Described {
    let image = u32::try_from(pid).ok().and_then(platform::image_of);
    Described {
        command: image.map(|image| image.display().to_string()),
        cwd: None,
        pgid: u32::try_from(pid)
            .ok()
            .and_then(platform::started_by)
            .map(i64::from),
    }
}

/// All it needs is part of the system.
pub(super) fn check() -> CheckResult {
    CheckResult {
        ok: true,
        missing: Vec::new(),
        message: None,
    }
}
