//! What two KodAct processes must not do at once: edit a settings file, continue one conversation.

use std::cell::Cell;
use std::hash::{Hash, Hasher};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use kodact_platform::lock::{byte_locks, ByteLocks};

/// Byte 0 is the settings files'; a session's is its id's hash, never 0.
const SETTINGS: i64 = 0;
/// How long an edit waits for another process's: one takes milliseconds.
const WAIT: Duration = Duration::from_secs(5);

static EDITING: Mutex<()> = Mutex::new(());
static SESSION: Mutex<Option<String>> = Mutex::new(None);
thread_local!(static DEPTH: Cell<u32> = const { Cell::new(0) });

fn locks() -> Option<&'static ByteLocks> {
    byte_locks(&crate::private_state_dir().ok()?.join("locks"))
}

/// Held from reading a settings file to writing it back, so an edit made meanwhile by another
/// process or thread isn't lost. Taken again by the same thread, it nests.
pub struct EditLock(Option<MutexGuard<'static, ()>>);

pub fn edit_lock() -> EditLock {
    let first = DEPTH.with(|d| d.replace(d.get() + 1) == 0);
    let guard = first.then(|| EDITING.lock().unwrap_or_else(PoisonError::into_inner));
    if let Some(l) = locks().filter(|_| first) {
        let start = Instant::now();
        // A process that hangs with the lock must not stop this one for good.
        while !l.try_lock(SETTINGS) && start.elapsed() < WAIT {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    EditLock(guard)
}

impl Drop for EditLock {
    fn drop(&mut self) {
        DEPTH.with(|d| d.set(d.get() - 1));
        if self.0.is_some() {
            if let Some(l) = locks() {
                l.unlock(SETTINGS);
            }
        }
    }
}

fn byte_of(session_id: &str) -> i64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    session_id.hash(&mut h);
    (h.finish() >> 2) as i64 + 1
}

/// Make `session_id` the conversation this process writes, letting go of the one before. `false`
/// when another KodAct has it open. Where locks don't work, always `true`.
pub fn hold_session(session_id: &str) -> bool {
    let mut held = SESSION.lock().unwrap_or_else(PoisonError::into_inner);
    if held.as_deref() == Some(session_id) {
        return true;
    }
    let Some(l) = locks() else { return true };
    if !l.try_lock(byte_of(session_id)) {
        return false;
    }
    if let Some(old) = held.replace(session_id.to_string()) {
        l.unlock(byte_of(&old));
    }
    true
}
