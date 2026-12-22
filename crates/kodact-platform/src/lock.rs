//! Locks other KodAct processes see: one byte each of one small file, taken without waiting and
//! given back by the system when the process ends, however it ends.

use std::fs::{File, OpenOptions};
use std::path::Path;
use std::sync::OnceLock;

/// The file whose bytes are the locks. Kept open for the process's life: on Unix, closing any
/// handle to it would give back every lock the process holds in it.
pub struct ByteLocks(File);

static OPEN: OnceLock<Option<ByteLocks>> = OnceLock::new();

/// The process's lock file, opened at `path` the first time. `None` where it can't be opened.
pub fn byte_locks(path: &Path) -> Option<&'static ByteLocks> {
    OPEN.get_or_init(|| {
        OpenOptions::new().read(true).write(true).create(true).truncate(false).open(path).ok().map(ByteLocks)
    })
    .as_ref()
}

#[cfg(unix)]
impl ByteLocks {
    fn set(&self, at: i64, kind: libc::c_int) -> bool {
        use std::os::fd::AsRawFd;
        // SAFETY: a zeroed `flock` is a valid one, and the descriptor is open for as long as `self`.
        unsafe {
            let mut l: libc::flock = std::mem::zeroed();
            l.l_type = kind as _;
            l.l_whence = libc::SEEK_SET as _;
            l.l_start = at as _;
            l.l_len = 1;
            libc::fcntl(self.0.as_raw_fd(), libc::F_SETLK, &l) == 0
        }
    }

    /// Take byte `at` if no other process has it.
    pub fn try_lock(&self, at: i64) -> bool {
        self.set(at, libc::F_WRLCK as _)
    }

    pub fn unlock(&self, at: i64) {
        self.set(at, libc::F_UNLCK as _);
    }
}

#[cfg(windows)]
impl ByteLocks {
    fn at(at: i64) -> windows_sys::Win32::System::IO::OVERLAPPED {
        // SAFETY: a zeroed OVERLAPPED is a valid one.
        let mut o: windows_sys::Win32::System::IO::OVERLAPPED = unsafe { std::mem::zeroed() };
        o.Anonymous.Anonymous.Offset = at as u32;
        o.Anonymous.Anonymous.OffsetHigh = (at >> 32) as u32;
        o
    }

    /// Take byte `at` if no other process has it.
    pub fn try_lock(&self, at: i64) -> bool {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{LockFileEx, LOCKFILE_EXCLUSIVE_LOCK, LOCKFILE_FAIL_IMMEDIATELY};
        let mut o = Self::at(at);
        let flags = LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY;
        // SAFETY: the handle is open for as long as `self`; `o` outlives the call, which doesn't wait.
        unsafe { LockFileEx(self.0.as_raw_handle() as _, flags, 0, 1, 0, &mut o) != 0 }
    }

    pub fn unlock(&self, at: i64) {
        use std::os::windows::io::AsRawHandle;
        let mut o = Self::at(at);
        // SAFETY: as in `try_lock`.
        unsafe { windows_sys::Win32::Storage::FileSystem::UnlockFileEx(self.0.as_raw_handle() as _, 0, 1, 0, &mut o) };
    }
}
