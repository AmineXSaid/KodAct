//! Starting helper processes quietly and stopping a command with everything it started.

use std::path::PathBuf;

/// Windows: start console programs without opening a console window (a host
/// that runs KodAct without a console, such as an IDE, would otherwise flash one
/// for every git, hook or shell call). No-op elsewhere.
pub fn no_window(cmd: &mut std::process::Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
    }
    let _ = cmd;
}

/// A command that is stopped as a whole: its own process group on Unix (the
/// terminal's Ctrl-C doesn't reach it); on Windows a hidden console, started
/// suspended so it joins its job before it can start anything. The spawned
/// process MUST then go to [`ProcessTree::attach`], which resumes it.
pub fn isolate(cmd: &mut std::process::Command) {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // `setsid()` creates a new session and process group (pgid == pid) and detaches from the
        // parent's controlling terminal (`/dev/tty`), so `sudo` / `ssh` cannot print password
        // prompts directly onto the TUI.
        unsafe {
            cmd.pre_exec(|| {
                if libc::setsid() == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        use windows_sys::Win32::System::Threading::{CREATE_NO_WINDOW, CREATE_SUSPENDED};
        cmd.creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED);
    }
}

/// Linux: this process's command line reads `title` from now on, whatever it was started with.
/// Call it once the arguments have been read and before another thread starts.
///
/// Any program can read another's arguments. `ps` lists them, and `pkill -f server.py` ends every
/// process whose arguments match, the ones it was started from included. A session's arguments
/// hold its prompt, so a model asked to fix server.py ended its own session when it restarted
/// that server. Everything but `title` goes, since any of it can match: a system prompt, a path.
/// Elsewhere nothing changes: the `pkill` of macOS and the BSDs passes over the processes it was
/// started from, and Windows has none.
///
/// The arguments are text the kernel put in the process's own memory, and it reads them back from
/// there whenever they are asked for, so they are changed by writing over them, as PostgreSQL does
/// to show what each of its processes is doing. `std::env::args` reads that memory too and is of
/// no use afterwards. If it can't be found, or holds anything but the arguments, it is left as it
/// is, and this returns false.
pub fn hide_arguments(title: &str) -> bool {
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::ffi::OsStrExt;
        let args: Vec<_> = std::env::args_os().collect();
        let expected: Vec<u8> = args.iter().flat_map(|a| a.as_bytes().iter().copied().chain([0])).collect();
        let Some((start, len)) = argument_memory().filter(|(_, len)| *len == expected.len()) else { return false };
        // SAFETY: the kernel placed the arguments at this address, on the stack of the main thread,
        // which is there, readable and writable, for as long as the process is. No other thread
        // runs, and nothing else holds a reference to them.
        let memory = unsafe { std::slice::from_raw_parts_mut(start as *mut u8, len) };
        if memory != expected {
            return false;
        }
        // The last byte stays zero: the kernel takes anything else there for a title that runs on
        // into the environment. With no room for `title`, the program's name as it was typed stays.
        let shown = if title.len() < len { title.as_bytes() } else { args[0].as_bytes() };
        memory.fill(0);
        memory[..shown.len()].copy_from_slice(shown);
        true
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = title;
        false
    }
}

/// Where the kernel put this process's arguments, and how long they are.
#[cfg(target_os = "linux")]
fn argument_memory() -> Option<(usize, usize)> {
    let stat = std::fs::read_to_string("/proc/self/stat").ok()?;
    // After the name, which may hold spaces and parentheses, come the state (field 3) and the
    // rest: the arguments' start and end are fields 48 and 49 (proc_pid_stat(5)).
    let mut fields = stat.get(stat.rfind(')')? + 1..)?.split_whitespace().skip(45);
    let start: usize = fields.next()?.parse().ok()?;
    let end: usize = fields.next()?.parse().ok()?;
    (start > 0 && end > start).then(|| (start, end - start))
}

/// As [`isolate`], but on Unix the command keeps the terminal: a hook that rings the bell or
/// shows a message through `/dev/tty` still can.
pub fn own_group(cmd: &mut std::process::Command) {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    #[cfg(windows)]
    isolate(cmd);
}

/// A started command and every process it starts.
/// Unix: its process group. Windows: a job object the process is placed in
/// right after it starts; children it creates join the job.
#[derive(Debug)]
pub struct ProcessTree {
    pid: u32,
    #[cfg(windows)]
    job: Option<Job>,
}

impl ProcessTree {
    /// Call right after spawning `pid` with [`isolate`] or [`own_group`].
    pub fn attach(pid: u32) -> ProcessTree {
        #[cfg(windows)]
        {
            let job = Job::for_process(pid);
            resume_threads(pid);
            ProcessTree { pid, job }
        }
        #[cfg(not(windows))]
        {
            ProcessTree { pid }
        }
    }

    pub fn pid(&self) -> u32 {
        self.pid
    }

    /// Stop the tree. Unix: SIGTERM to the group, SIGKILL 300 ms later.
    /// Windows: terminate every process in the job at once (there is no
    /// polite signal for a windowless console tree).
    pub fn kill(&self) {
        #[cfg(unix)]
        {
            let pgid = self.pid as i32;
            // SAFETY: plain syscalls; a negative pid addresses the process group.
            unsafe {
                libc::kill(-pgid, libc::SIGTERM);
            }
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(300));
                unsafe {
                    libc::kill(-pgid, libc::SIGKILL);
                }
            });
        }
        #[cfg(windows)]
        {
            match &self.job {
                Some(j) => j.terminate(),
                None => terminate_pid(self.pid),
            }
        }
    }

    /// Ask the tree to stop as a person's Ctrl-C does: SIGINT to the group, and nothing after it.
    /// Package managers stop on it without breaking their database (apt finishes the dpkg run it
    /// is in; dpkg ignores it while a maintainer script runs), where SIGTERM, alone or followed by
    /// SIGKILL, leaves the database half-updated: measured with apt 2.8 and dpkg 1.22. Windows has
    /// no such signal for a windowless console tree: the tree is stopped at once, as by [`kill`].
    ///
    /// [`kill`]: ProcessTree::kill
    pub fn interrupt(&self) {
        #[cfg(unix)]
        {
            // SAFETY: a plain syscall; a negative pid addresses the process group.
            unsafe {
                libc::kill(-(self.pid as i32), libc::SIGINT);
            }
        }
        #[cfg(windows)]
        self.kill();
    }

    /// Linux: the processes in the tree's group now, zombies left out (empty on other systems).
    /// A process that started a session of its own is not in it: apt runs dpkg that way.
    pub fn members(&self) -> Vec<ProcInfo> {
        #[cfg(target_os = "linux")]
        {
            let Ok(dir) = std::fs::read_dir("/proc") else { return vec![] };
            dir.filter_map(|e| e.ok()?.file_name().to_str()?.parse::<u32>().ok())
                .filter_map(proc_info)
                .filter(|p| p.group == self.pid)
                .collect()
        }
        #[cfg(not(target_os = "linux"))]
        {
            vec![]
        }
    }
}

/// A running process, as Linux shows it under /proc.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcInfo {
    pub pid: u32,
    pub ppid: u32,
    /// Its process group.
    pub group: u32,
    /// The program's name (`comm`).
    pub name: String,
    /// Its arguments, joined with spaces.
    pub cmdline: String,
}

/// Linux: the process `pid`. `None` once it has exited or is a zombie, and on other systems.
pub fn proc_info(pid: u32) -> Option<ProcInfo> {
    #[cfg(target_os = "linux")]
    {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        let (name, state, ppid, group) = parse_stat(&stat)?;
        if state == 'Z' {
            return None;
        }
        let raw = std::fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
        let cmdline = raw
            .split(|b| *b == 0)
            .filter(|a| !a.is_empty())
            .map(|a| String::from_utf8_lossy(a).into_owned())
            .collect::<Vec<_>>()
            .join(" ");
        Some(ProcInfo { pid, ppid, group, name, cmdline })
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = pid;
        None
    }
}

/// Linux: whether `pid`, or a process it descends from, is in the process group `group`. A
/// program that started a session of its own (dpkg under apt) still descends from the command
/// that started it. `false` on other systems.
pub fn descends_from_group(pid: u32, group: u32) -> bool {
    let mut next = pid;
    for _ in 0..64 {
        let Some(p) = proc_info(next) else { return false };
        if p.group == group {
            return true;
        }
        if p.ppid <= 1 {
            return false;
        }
        next = p.ppid;
    }
    false
}

/// `pid (comm) state ppid pgrp …`: the name, the state, the parent and the group. The name may
/// hold spaces and parentheses, so it ends at the last `)`.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn parse_stat(stat: &str) -> Option<(String, char, u32, u32)> {
    let open = stat.find('(')?;
    let close = stat.rfind(')')?;
    let name = stat.get(open + 1..close)?.to_string();
    let mut rest = stat.get(close + 1..)?.split_whitespace();
    let state = rest.next()?.chars().next()?;
    let ppid = rest.next()?.parse().ok()?;
    let group = rest.next()?.parse().ok()?;
    Some((name, state, ppid, group))
}

#[cfg(windows)]
#[derive(Debug)]
struct Job(isize);

#[cfg(windows)]
impl Job {
    fn for_process(pid: u32) -> Option<Job> {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::JobObjects::{AssignProcessToJobObject, CreateJobObjectW};
        use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_SET_QUOTA, PROCESS_TERMINATE};
        // SAFETY: handles are checked for null and closed exactly once.
        unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if job.is_null() {
                return None;
            }
            let job = Job(job as isize);
            let proc = OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, 0, pid);
            if proc.is_null() {
                return None;
            }
            let ok = AssignProcessToJobObject(job.0 as _, proc) != 0;
            CloseHandle(proc);
            ok.then_some(job)
        }
    }

    fn terminate(&self) {
        // SAFETY: the handle is owned by self.
        unsafe {
            windows_sys::Win32::System::JobObjects::TerminateJobObject(self.0 as _, 1);
        }
    }
}

#[cfg(windows)]
impl Drop for Job {
    fn drop(&mut self) {
        // SAFETY: owned handle, closed once. Without KILL_ON_JOB_CLOSE the
        // processes keep running, as an exited command's background children do on Unix.
        unsafe {
            windows_sys::Win32::Foundation::CloseHandle(self.0 as _);
        }
    }
}

/// Resume the threads of a process started with CREATE_SUSPENDED (its main
/// thread; std doesn't hand out the thread handle).
#[cfg(windows)]
fn resume_threads(pid: u32) {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Thread32First, Thread32Next, TH32CS_SNAPTHREAD, THREADENTRY32,
    };
    use windows_sys::Win32::System::Threading::{OpenThread, ResumeThread, THREAD_SUSPEND_RESUME};
    // SAFETY: snapshot and thread handles are checked and closed; the entry is sized.
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
        if snap == INVALID_HANDLE_VALUE {
            return;
        }
        let mut e: THREADENTRY32 = std::mem::zeroed();
        e.dwSize = std::mem::size_of::<THREADENTRY32>() as u32;
        let mut more = Thread32First(snap, &mut e) != 0;
        while more {
            if e.th32OwnerProcessID == pid {
                let t = OpenThread(THREAD_SUSPEND_RESUME, 0, e.th32ThreadID);
                if !t.is_null() {
                    ResumeThread(t);
                    CloseHandle(t);
                }
            }
            more = Thread32Next(snap, &mut e) != 0;
        }
        CloseHandle(snap);
    }
}

#[cfg(windows)]
fn terminate_pid(pid: u32) {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{OpenProcess, TerminateProcess, PROCESS_TERMINATE};
    // SAFETY: handle checked and closed.
    unsafe {
        let h = OpenProcess(PROCESS_TERMINATE, 0, pid);
        if !h.is_null() {
            TerminateProcess(h, 1);
            CloseHandle(h);
        }
    }
}

/// Where a bare program name resolves on PATH. On Windows each `PATHEXT`
/// extension is tried (`npx` -> `npx.cmd`), which `Command::new` doesn't do.
pub fn find_program(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    let exts: Vec<String> = if cfg!(windows) {
        let pathext = std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into());
        let mut v: Vec<String> = pathext.split(';').filter(|e| !e.is_empty()).map(str::to_string).collect();
        if std::path::Path::new(name).extension().is_some() {
            v.insert(0, String::new());
        }
        v
    } else {
        vec![String::new()]
    };
    std::env::split_paths(&path)
        .find_map(|dir| exts.iter().map(|e| dir.join(format!("{name}{e}"))).find(|p| p.is_file()))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::io::Read;
    use std::process::Stdio;

    #[test]
    fn kill_stops_the_command_and_its_children() {
        let mut c = std::process::Command::new("/bin/sh");
        c.arg("-c").arg("sleep 30 & sleep 30").stdout(Stdio::piped());
        isolate(&mut c);
        let mut child = c.spawn().unwrap();
        let tree = ProcessTree::attach(child.id());
        let started = std::time::Instant::now();
        tree.kill();
        let _ = child.wait();
        // The background `sleep` held stdout too: EOF means it is gone.
        let mut s = String::new();
        child.stdout.take().unwrap().read_to_string(&mut s).unwrap();
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
    }

    #[test]
    fn a_stat_line_is_read_whatever_the_name_holds() {
        assert_eq!(parse_stat("42 (apt-get) S 7 40 40 0"), Some(("apt-get".into(), 'S', 7, 40)));
        assert_eq!(parse_stat("9 (my (odd) name) Z 1 9 9"), Some(("my (odd) name".into(), 'Z', 1, 9)));
        assert_eq!(parse_stat("garbage"), None);
    }

    /// SIGINT reaches the group and ends a command that doesn't catch it; one that does decides.
    #[test]
    fn interrupt_sends_sigint_to_the_group() {
        let mut c = std::process::Command::new("/bin/sh");
        c.arg("-c").arg("trap 'echo got-int; exit 3' INT; sleep 30").stdout(Stdio::piped());
        isolate(&mut c);
        let mut child = c.spawn().unwrap();
        let tree = ProcessTree::attach(child.id());
        std::thread::sleep(std::time::Duration::from_millis(200));
        tree.interrupt();
        let status = child.wait().unwrap();
        let mut s = String::new();
        child.stdout.take().unwrap().read_to_string(&mut s).unwrap();
        assert_eq!((status.code(), s.trim()), (Some(3), "got-int"));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_members_of_a_group_are_listed_with_their_arguments() {
        let mut c = std::process::Command::new("/bin/sh");
        c.arg("-c").arg("sleep 31 & sleep 32; wait");
        isolate(&mut c);
        let mut child = c.spawn().unwrap();
        let tree = ProcessTree::attach(child.id());
        std::thread::sleep(std::time::Duration::from_millis(200));
        let members = tree.members();
        assert!(members.iter().any(|p| p.name == "sleep" && p.cmdline == "sleep 31"), "{members:?}");
        let sleeper = members.iter().find(|p| p.cmdline == "sleep 32").unwrap().pid;
        assert!(descends_from_group(sleeper, tree.pid()));
        assert!(!descends_from_group(std::process::id(), tree.pid()), "the test itself is outside it");
        tree.kill();
        let _ = child.wait();
    }
}

#[cfg(all(test, target_os = "linux"))]
mod isolate_tests {
    use super::isolate;

    /// An isolated command leads its own session and its own process group: it has no
    /// controlling terminal to print a password prompt on, and stopping its group reaches
    /// everything it started. Read from `/proc/<pid>/stat` (pgrp and session are fields 5 and 6).
    #[test]
    fn an_isolated_command_leads_its_own_session_and_group() {
        let script = r#"read -r pid _ _ _ pgrp sid _ < /proc/$$/stat; echo "$pid $pgrp $sid""#;
        let mut c = std::process::Command::new("sh");
        c.args(["-c", script]).stdin(std::process::Stdio::null());
        isolate(&mut c);
        let out = c.output().unwrap();
        let line = String::from_utf8_lossy(&out.stdout);
        let ids: Vec<&str> = line.split_whitespace().collect();
        assert_eq!(ids.len(), 3, "{line}");
        assert_eq!(ids[0], ids[1], "its own process group: {line}");
        assert_eq!(ids[0], ids[2], "its own session: {line}");
        // A command not isolated shares the session of the process that started it.
        let plain = std::process::Command::new("sh").args(["-c", script]).output().unwrap();
        let line = String::from_utf8_lossy(&plain.stdout);
        let ids: Vec<&str> = line.split_whitespace().collect();
        assert_ne!(ids[0], ids[2], "not isolated: {line}");
    }
}
