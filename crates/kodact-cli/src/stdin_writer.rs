//! Who holds the other end of a piped stdin, so `kodact -p "prompt"` knows whether to wait for it.
//!
//! A pipe can't say whether more is coming. Who writes to it can: a command before kodact in a
//! shell pipeline (`make 2>&1 | kodact -p "why did it fail"`) is still working and its output is
//! the point, so it is waited for to the end; a pipe left open by the program that started
//! kodact (a CI runner, an IDE, a script's `subprocess.run`, `ssh`) is a channel nobody will
//! write to, so it is not. Linux tells through `/proc`; elsewhere, or when it can't be told, the
//! caller keeps its short wait.

/// The holders of stdin's write end, as far as they can be seen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Writer {
    /// Only the processes that started kodact (its parent and theirs).
    Ancestors,
    /// Another process, as a command piped in from a shell.
    Producer,
    /// Not a pipe, or nothing could be read about it.
    Unknown,
}

#[cfg(target_os = "linux")]
pub fn stdin_writer() -> Writer {
    use std::fs;
    let Ok(target) = fs::read_link("/proc/self/fd/0") else { return Writer::Unknown };
    if !target.to_string_lossy().starts_with("pipe:") {
        return Writer::Unknown;
    }
    let me = std::process::id();
    let ancestors = ancestors(me);
    let mut writers = vec![];
    let Ok(procs) = fs::read_dir("/proc") else { return Writer::Unknown };
    for p in procs.flatten() {
        let Some(pid) = p.file_name().to_str().and_then(|s| s.parse::<u32>().ok()) else { continue };
        if pid == me {
            continue;
        }
        let Ok(fds) = fs::read_dir(p.path().join("fd")) else { continue };
        for fd in fds.flatten() {
            if fs::read_link(fd.path()).ok().as_ref() != Some(&target) {
                continue;
            }
            let info = fs::read_to_string(p.path().join("fdinfo").join(fd.file_name())).unwrap_or_default();
            let flags = info
                .lines()
                .find_map(|l| l.strip_prefix("flags:"))
                .and_then(|f| u32::from_str_radix(f.trim(), 8).ok())
                .unwrap_or(0);
            // O_WRONLY or O_RDWR: this process can write to kodact's stdin.
            if flags & 0b11 != 0 {
                writers.push(pid);
            }
        }
    }
    classify(&writers, &ancestors)
}

#[cfg(not(target_os = "linux"))]
pub fn stdin_writer() -> Writer {
    Writer::Unknown
}

/// What the writers found say: none seen is unknown (another user's process, a namespace).
fn classify(writers: &[u32], ancestors: &[u32]) -> Writer {
    if writers.is_empty() {
        Writer::Unknown
    } else if writers.iter().all(|w| ancestors.contains(w)) {
        Writer::Ancestors
    } else {
        Writer::Producer
    }
}

/// The parent chain of `pid`, nearest first, up to init.
#[cfg(target_os = "linux")]
fn ancestors(pid: u32) -> Vec<u32> {
    let mut out = vec![];
    let mut at = pid;
    while out.len() < 256 {
        let Ok(stat) = std::fs::read_to_string(format!("/proc/{at}/stat")) else { break };
        // The name is in parentheses and may hold spaces: the fields after its last ')'.
        let Some(ppid) = stat.rsplit_once(')').and_then(|(_, rest)| rest.split_whitespace().nth(1)?.parse().ok())
        else {
            break;
        };
        if ppid == 0 {
            break;
        }
        out.push(ppid);
        at = ppid;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writers_are_told_apart() {
        assert_eq!(classify(&[], &[10, 1]), Writer::Unknown);
        assert_eq!(classify(&[10], &[10, 1]), Writer::Ancestors);
        assert_eq!(classify(&[10, 42], &[10, 1]), Writer::Producer);
    }
}
