//! OS differences in one place: which shell runs commands and how a command
//! is handed to it, how a process tree is stopped, and how paths are shown.
//! Everything that decides by OS is a pure function of an [`shell::Os`] value,
//! so the Windows rules are unit-tested on Linux CI.

pub mod lock;
pub mod path;
pub mod process;
pub mod shell;

/// Whether SIGHUP is ignored in this process, as `nohup` leaves it. Ask before installing a
/// handler for it, which would undo that.
#[cfg(unix)]
pub fn hangup_ignored() -> bool {
    let mut current: libc::sigaction = unsafe { std::mem::zeroed() };
    // Safety: a null new action only reads the current one into `current`.
    let read = unsafe { libc::sigaction(libc::SIGHUP, std::ptr::null(), &mut current) };
    read == 0 && current.sa_sigaction == libc::SIG_IGN
}

/// The system's temporary folder, or `/tmp` when `$TMPDIR` names one that isn't there: a command
/// then failed to note where it ended, and said so in its output each time.
pub fn temp_dir() -> std::path::PathBuf {
    let dir = std::env::temp_dir();
    if cfg!(unix) && !dir.is_dir() {
        return "/tmp".into();
    }
    dir
}
