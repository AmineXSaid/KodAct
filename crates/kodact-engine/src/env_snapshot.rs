//! The environment snapshot (`prompt.envSnapshot`, off until measured): what the working
//! directory holds, which toolchains are on `PATH`, and the machine's CPUs and memory, taken once
//! at the start of a session and put in the environment section.
//!
//! A model new to a machine spends its first turns finding these out (`ls`, `which python3`,
//! `nproc`). An agent that searched over harness code for Terminal-Bench found that handing them
//! over before the first turn saved 2 to 5 of those turns (Meta-Harness, arXiv 2603.28052).
//!
//! It costs no process and no model call: a directory read, a few hundred `stat`s along `PATH`,
//! and `/proc` on Linux. What it adds to every request is a few lines, the same on any window, and
//! it stays fixed for the session, so the prompt cache keeps it.

use std::path::{Path, PathBuf};

/// Names shown from the top of the working directory: enough to see what kind of project it is,
/// a hundred tokens or so; the rest are counted.
const TOP_ENTRIES: usize = 20;

/// Directory entries read at most, so a folder with a million files costs no more than this.
const READ_AT_MOST: usize = 2_000;

/// Languages, build tools, package managers and container tools looked for on `PATH`, in the
/// order they are shown. Only those found are named.
const PROGRAMS: &[&str] = &[
    "python3", "python", "pip3", "pip", "uv", "poetry", "conda", "node", "npm", "pnpm", "yarn", "bun", "deno", "cargo",
    "rustc", "go", "java", "javac", "mvn", "gradle", "kotlinc", "scala", "sbt", "gcc", "g++", "clang", "make", "cmake",
    "ninja", "meson", "bazel", "ruby", "bundle", "php", "composer", "perl", "dotnet", "swift", "ghc", "cabal", "stack",
    "zig", "lua", "R", "julia", "elixir", "erlang", "ocaml", "opam", "docker", "podman", "apt-get", "dnf", "yum",
    "apk", "pacman", "zypper", "brew", "nix",
];

/// The snapshot's lines for the environment section, each ending in a newline.
pub fn collect(cwd: &Path) -> String {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let dirs: Vec<PathBuf> = std::env::split_paths(&path).collect();
    render(cwd, &dirs, home_dir().as_deref())
}

fn render(cwd: &Path, path_dirs: &[PathBuf], home: Option<&Path>) -> String {
    let mut s = String::new();
    if let Some(top) = top_of(cwd, home) {
        s.push_str(&format!("Top of the working directory: {top}\n"));
    }
    let found = programs_on(path_dirs);
    if !found.is_empty() {
        s.push_str(&format!("Programs on PATH: {}\n", found.join(", ")));
    }
    if let Some(m) = machine() {
        s.push_str(&format!("Machine: {m}\n"));
    }
    s
}

/// The first names in the working directory, folders marked with `/`, sorted. `None` for the
/// home directory, whose folders are the person's own and say nothing about a project.
fn top_of(cwd: &Path, home: Option<&Path>) -> Option<String> {
    if home.is_some_and(|h| same_dir(h, cwd)) {
        return None;
    }
    let rd = std::fs::read_dir(cwd).ok()?;
    let mut names = vec![];
    let mut more = false;
    for e in rd.flatten() {
        if names.len() == READ_AT_MOST {
            more = true;
            break;
        }
        let name = e.file_name().to_string_lossy().into_owned();
        if name == ".git" {
            continue;
        }
        let dir = e.file_type().map(|t| t.is_dir()).unwrap_or(false)
            || (e.file_type().map(|t| t.is_symlink()).unwrap_or(false) && e.path().is_dir());
        names.push(if dir { format!("{name}/") } else { name });
    }
    if names.is_empty() {
        return Some("(empty)".into());
    }
    names.sort_by_key(|n| n.to_lowercase());
    let total = names.len();
    let mut out = names.into_iter().take(TOP_ENTRIES).collect::<Vec<_>>().join(", ");
    if more {
        out.push_str(&format!(" … (more than {READ_AT_MOST} entries; the first read are shown)"));
    } else if total > TOP_ENTRIES {
        out.push_str(&format!(" … ({} more)", total - TOP_ENTRIES));
    }
    Some(out)
}

fn same_dir(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).filter(|h| !h.is_empty()).map(PathBuf::from)
}

/// The programs of [`PROGRAMS`] that some `PATH` directory holds as an executable file.
fn programs_on(dirs: &[PathBuf]) -> Vec<&'static str> {
    PROGRAMS.iter().copied().filter(|p| dirs.iter().any(|d| is_program(d, p))).collect()
}

#[cfg(unix)]
fn is_program(dir: &Path, name: &str) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(dir.join(name)).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn is_program(dir: &Path, name: &str) -> bool {
    ["exe", "cmd", "bat", "com"].iter().any(|ext| dir.join(format!("{name}.{ext}")).is_file())
}

/// "8 CPUs, 15.6 GiB memory (11.2 GiB available)": the CPUs this process may use (a container's
/// quota counts), and on Linux the memory, under a container's limit when it sets a lower one.
fn machine() -> Option<String> {
    let cpus = std::thread::available_parallelism().ok().map(|n| n.get());
    let mem = memory();
    let mut parts = vec![];
    if let Some(n) = cpus {
        parts.push(format!("{n} CPU{}", if n == 1 { "" } else { "s" }));
    }
    if let Some((total, avail)) = mem {
        parts.push(match avail {
            Some(a) => format!("{} memory ({} available)", gib(total), gib(a)),
            None => format!("{} memory", gib(total)),
        });
    }
    (!parts.is_empty()).then(|| parts.join(", "))
}

/// Total and available memory in bytes.
#[cfg(target_os = "linux")]
fn memory() -> Option<(u64, Option<u64>)> {
    let info = std::fs::read_to_string("/proc/meminfo").ok()?;
    let field = |key: &str| {
        info.lines()
            .find_map(|l| l.strip_prefix(key))
            .and_then(|v| v.trim().trim_end_matches("kB").trim().parse::<u64>().ok())
            .map(|kb| kb * 1024)
    };
    let mut total = field("MemTotal:")?;
    let mut avail = field("MemAvailable:");
    // cgroup v2: a container's limit, when it is lower than the machine's memory.
    let limit = std::fs::read_to_string("/sys/fs/cgroup/memory.max").ok().and_then(|v| v.trim().parse::<u64>().ok());
    if let Some(limit) = limit.filter(|&l| l < total) {
        let used =
            std::fs::read_to_string("/sys/fs/cgroup/memory.current").ok().and_then(|v| v.trim().parse::<u64>().ok());
        total = limit;
        avail = used.map(|u| limit.saturating_sub(u)).or(avail.map(|a| a.min(limit)));
    }
    Some((total, avail))
}

#[cfg(not(target_os = "linux"))]
fn memory() -> Option<(u64, Option<u64>)> {
    None
}

fn gib(bytes: u64) -> String {
    format!("{:.1} GiB", bytes as f64 / (1024.0 * 1024.0 * 1024.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_the_top_of_the_directory_sorted_with_folders_marked() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("README.md"), "").unwrap();
        std::fs::write(d.path().join("Cargo.toml"), "").unwrap();
        std::fs::create_dir(d.path().join("src")).unwrap();
        std::fs::create_dir(d.path().join(".git")).unwrap();
        let top = top_of(d.path(), None).unwrap();
        assert_eq!(top, "Cargo.toml, README.md, src/");
    }

    #[test]
    fn a_long_directory_shows_twenty_and_counts_the_rest() {
        let d = tempfile::tempdir().unwrap();
        for i in 0..25 {
            std::fs::write(d.path().join(format!("f{i:02}")), "").unwrap();
        }
        let top = top_of(d.path(), None).unwrap();
        assert!(top.starts_with("f00, f01,") && top.ends_with("f19 … (5 more)"), "{top}");
    }

    #[test]
    fn an_empty_directory_says_so_and_the_home_directory_is_not_listed() {
        let d = tempfile::tempdir().unwrap();
        assert_eq!(top_of(d.path(), None).as_deref(), Some("(empty)"));
        std::fs::write(d.path().join("diary.txt"), "").unwrap();
        assert_eq!(top_of(d.path(), Some(d.path())), None);
    }

    #[cfg(unix)]
    #[test]
    fn names_only_the_executable_programs_found_on_path() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        for (name, mode) in [("python3", 0o755), ("cargo", 0o755), ("node", 0o644)] {
            let p = d.path().join(name);
            std::fs::write(&p, "").unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(mode)).unwrap();
        }
        std::fs::create_dir(d.path().join("go")).unwrap();
        assert_eq!(programs_on(&[d.path().to_path_buf()]), vec!["python3", "cargo"]);
        let out = render(d.path(), &[d.path().to_path_buf()], None);
        assert!(out.contains("Programs on PATH: python3, cargo\n"), "{out}");
    }

    #[test]
    fn nothing_found_adds_no_line() {
        let d = tempfile::tempdir().unwrap();
        let out = render(d.path(), &[], Some(d.path()));
        assert!(!out.contains("Top of") && !out.contains("Programs"), "{out}");
    }
}
