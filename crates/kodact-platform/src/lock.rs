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

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::path::PathBuf;
    use std::process::{Child, Command, Stdio};

    /// The lock file, for the second process of the test below: this same test, run again.
    const OTHER: &str = "KODACT_TEST_LOCK_FILE";
    /// As far into the file as a session's byte can be.
    const FAR: i64 = i64::MAX >> 2;

    fn open(path: &Path) -> ByteLocks {
        let file = OpenOptions::new().read(true).write(true).create(true).truncate(false).open(path);
        ByteLocks(file.unwrap())
    }

    /// The other process: takes both bytes, says how that went, and keeps them until it is told
    /// to let one go, then until it is killed.
    fn other(path: PathBuf) {
        let locks = open(&path);
        println!("\ntook {} {}", locks.try_lock(0), locks.try_lock(FAR));
        let mut line = String::new();
        std::io::stdin().read_line(&mut line).unwrap();
        locks.unlock(0);
        println!("\ntook let go");
        std::io::stdin().read_line(&mut line).unwrap();
        std::thread::sleep(std::time::Duration::from_secs(60));
    }

    fn says(out: &mut impl BufRead) -> String {
        out.lines().map(Result::unwrap).find_map(|l| l.strip_prefix("took ").map(str::to_string)).unwrap()
    }

    struct Killed(Child);
    impl Drop for Killed {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    #[test]
    fn a_byte_is_one_process_s_until_it_lets_go_or_dies() {
        if let Some(path) = std::env::var_os(OTHER) {
            return other(path.into());
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("locks");
        let locks = open(&path);
        let mut c = Command::new(std::env::current_exe().unwrap());
        c.args(["--exact", "--nocapture", "lock::tests::a_byte_is_one_process_s_until_it_lets_go_or_dies"]);
        c.env(OTHER, &path).stdin(Stdio::piped()).stdout(Stdio::piped());
        let mut child = Killed(c.spawn().unwrap());
        let mut out = BufReader::new(child.0.stdout.take().unwrap());
        assert_eq!(says(&mut out), "true true");
        assert!(!locks.try_lock(0) && !locks.try_lock(FAR), "both are the other's");
        assert!(locks.try_lock(1), "the bytes beside them are free");

        child.0.stdin.as_mut().unwrap().write_all(b"let go\n").unwrap();
        assert_eq!(says(&mut out), "let go");
        assert!(locks.try_lock(0), "let go");
        assert!(!locks.try_lock(FAR), "the other byte is still held");

        drop(child);
        // Windows gives a killed process's locks back when it gets to it.
        let mut tries = 0..200;
        let mut free = || tries.next().map(|_| std::thread::sleep(std::time::Duration::from_millis(50)));
        while !locks.try_lock(FAR) {
            free().expect("a process that dies gives its locks back");
        }
    }
}
