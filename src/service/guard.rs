//! The deadline of one render.
//!
//! Pattern: Watchdog - what happens when a render is too slow. A thread cannot be stopped, so the process is the border: the
//! caller gets a problem (504, `deadlineProblemType`), and after a short grace `expire` ends the process.

use std::time::Duration;

/// A render that takes longer ends the process (see [`Guard`]); this is the default, `FS_RUNNER_HTML_DEADLINE_SECS` sets another.
pub const DEFAULT_DEADLINE: Duration = Duration::from_secs(10);
/// Name of the environment variable that sets the deadline in seconds.
pub const DEADLINE_ENV: &str = "FS_RUNNER_HTML_DEADLINE_SECS";
/// Exit code after a missed deadline (`EX_TEMPFAIL`: try again; the launcher starts the service again).
pub const EXIT_DEADLINE: i32 = 75;
/// Time between the answer "too slow" and the end of the process, so the answer can leave.
pub(super) const GRACE: Duration = Duration::from_millis(500);

/// Pattern: Watchdog - what happens when a render is too slow. A thread cannot be stopped, so the process is the border: the
/// caller gets a problem (504, `deadlineProblemType`), and after a short grace `expire` ends the process.
#[derive(Clone, Copy)]
pub struct Guard {
    /// Longest time one render may take.
    pub deadline: Duration,
    /// Called after the grace when the deadline is missed; the default ends the process with [`EXIT_DEADLINE`].
    pub expire: fn(),
}

fn exit_process() {
    eprintln!(
        "fs-runner-html: a render missed its deadline; ending the process (exit {EXIT_DEADLINE})"
    );
    std::process::exit(EXIT_DEADLINE);
}

impl Default for Guard {
    fn default() -> Self {
        Self {
            deadline: DEFAULT_DEADLINE,
            expire: exit_process,
        }
    }
}

/// The deadline from the value of [`DEADLINE_ENV`] (`None` = not set = default).
///
/// # Errors
/// Text for a value that is not a whole number of seconds above 0.
pub fn deadline_from(value: Option<&str>) -> Result<Duration, String> {
    match value {
        None => Ok(DEFAULT_DEADLINE),
        Some(v) => match v.trim().parse::<u64>() {
            Ok(s) if s > 0 => Ok(Duration::from_secs(s)),
            _ => Err(format!(
                "{DEADLINE_ENV} must be a whole number of seconds above 0, not {v:?}"
            )),
        },
    }
}
