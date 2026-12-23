//! `kodact skill` and `kodact plugin`: install skills and plugins from a git repository (GitHub
//! `owner/repo[/path][@ref]`, a git URL, a GitHub link to a folder) or a local folder.
//!
//! Nothing is written before the person has seen what it is: each skill's or plugin's files,
//! the scripts among them, its hooks and MCP servers (code that runs without being asked for),
//! and where it goes. Without a terminal to ask on, `--yes` is needed. A repository is cloned at
//! one commit; that commit is recorded beside what was installed (`.kodact-source.json`), so
//! `update` shows what changed before replacing it and `remove` only removes what it installed.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::{json, Value};

use crate::args::{PluginAction, SkillAction};
use crate::exit::{self, Fail};
use crate::term;

/// The file that records where an installed skill or plugin came from.
pub const RECORD: &str = ".kodact-source.json";

/// Where a skill or plugin comes from.
#[derive(Debug, Clone, PartialEq)]
pub struct Source {
    pub kind: SourceKind,
    /// A folder inside the repository or local folder.
    pub subpath: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum SourceKind {
    /// A git repository, at a branch, tag or commit (`None`: its default branch).
    Git {
        url: String,
        rref: Option<String>,
    },
    Local(PathBuf),
}

fn safe_segment(p: &str) -> bool {
    !p.is_empty() && p != "." && p != ".." && p.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
}

fn non_empty(s: String) -> Option<String> {
    let s = s.trim_matches('/').to_string();
    (!s.is_empty()).then_some(s)
}

/// Read what the person typed: a local folder, a GitHub link (to a repository, a folder in it
/// (`/tree/<ref>/<path>`) or a file (`/blob/...`, its folder)), a git URL, or `owner/repo`
/// with an optional folder and `@ref`.
pub fn parse_source(spec: &str, cwd: &Path) -> Result<Source, String> {
    let s = spec.trim().trim_end_matches('/');
    if s.is_empty() {
        return Err("name a source: owner/repo, a git URL, or a folder".into());
    }
    let local = match s.strip_prefix("~/") {
        Some(rest) => kodact_config::home().join(rest),
        None => PathBuf::from(s),
    };
    let local = if local.is_absolute() { local } else { cwd.join(local) };
    if local.is_dir() {
        let dir = kodact_platform::path::canonicalize(&local).unwrap_or(local);
        return Ok(Source { kind: SourceKind::Local(dir), subpath: None });
    }
    if s.starts_with('.') || s.starts_with('/') || s.starts_with('~') {
        return Err(format!("no folder at {}", local.display()));
    }
    let github = |o: &str, r: &str| format!("https://github.com/{o}/{}.git", r.trim_end_matches(".git"));
    if let Some(rest) = s.strip_prefix("https://github.com/").or_else(|| s.strip_prefix("http://github.com/")) {
        let parts: Vec<&str> = rest.split('/').collect();
        if parts.len() >= 2 && safe_segment(parts[0]) && safe_segment(parts[1]) {
            let url = github(parts[0], parts[1]);
            if parts.len() >= 4 && (parts[2] == "tree" || parts[2] == "blob") {
                let mut path = parts[4..].join("/");
                if parts[2] == "blob" {
                    path = Path::new(&path).parent().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
                }
                if path.split('/').any(|p| p == "..") {
                    return Err(format!("{spec:?}: a path with '..'"));
                }
                let kind = SourceKind::Git { url, rref: Some(parts[3].to_string()) };
                return Ok(Source { kind, subpath: non_empty(path) });
            }
            if parts.len() == 2 {
                return Ok(Source { kind: SourceKind::Git { url, rref: None }, subpath: None });
            }
        }
        return Err(format!("{spec:?}: expected https://github.com/owner/repo, or a link to a folder in it"));
    }
    if s.contains("://") || s.starts_with("git@") || s.ends_with(".git") {
        return Ok(Source { kind: SourceKind::Git { url: s.to_string(), rref: None }, subpath: None });
    }
    let (body, rref) = match s.rsplit_once('@') {
        Some((b, r)) if !r.is_empty() && !r.contains('/') => (b, Some(r.to_string())),
        _ => (s, None),
    };
    let parts: Vec<&str> = body.split('/').collect();
    if parts.len() >= 2 && parts.iter().all(|p| safe_segment(p)) {
        let kind = SourceKind::Git { url: github(parts[0], parts[1]), rref };
        return Ok(Source { kind, subpath: non_empty(parts[2..].join("/")) });
    }
    Err(format!("{spec:?} is not a folder, a git URL, or owner/repo[/path][@ref]"))
}

/// A source fetched to disk. A clone is deleted when this is dropped.
struct Checkout {
    root: PathBuf,
    /// `root` and the source's folder.
    dir: PathBuf,
    commit: Option<String>,
    temp: Option<PathBuf>,
}

impl Drop for Checkout {
    fn drop(&mut self) {
        if let Some(t) = &self.temp {
            let _ = std::fs::remove_dir_all(t);
        }
    }
}

fn git(args: &[&str], dir: Option<&Path>) -> Result<String, String> {
    let mut c = Command::new("git");
    if let Some(d) = dir {
        c.arg("-C").arg(d);
    }
    c.args(args).env("GIT_TERMINAL_PROMPT", "0").stdin(Stdio::null());
    let out =
        c.output().map_err(|e| format!("git could not start ({e}); git is needed to install from a repository"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

fn fetch(src: &Source) -> Result<Checkout, Fail> {
    let (root, commit, temp) = match &src.kind {
        SourceKind::Local(p) => (p.clone(), None, None),
        SourceKind::Git { url, rref } => {
            let tmp = kodact_config::cache_dir().join("install").join(uuid::Uuid::new_v4().to_string());
            std::fs::create_dir_all(tmp.parent().unwrap_or(&tmp))
                .map_err(|e| Fail::config(format!("cannot make {}: {e}", tmp.display())))?;
            let t = tmp.to_string_lossy().into_owned();
            let mut args = vec!["clone", "--quiet", "--depth", "1"];
            if let Some(r) = rref {
                args.extend(["--branch", r.as_str()]);
            }
            args.extend([url.as_str(), t.as_str()]);
            if let Err(first) = git(&args, None) {
                // A commit, not a branch or tag: the whole history, then that commit.
                let _ = std::fs::remove_dir_all(&tmp);
                let Some(r) = rref else {
                    return Err(Fail::config(format!("could not clone {url}: {first}")));
                };
                git(&["clone", "--quiet", url, &t], None)
                    .and_then(|_| git(&["checkout", "--quiet", r], Some(&tmp)))
                    .map_err(|e| {
                        let _ = std::fs::remove_dir_all(&tmp);
                        Fail::config(format!("could not clone {url} at {r}: {e}"))
                    })?;
            }
            let commit = git(&["rev-parse", "HEAD"], Some(&tmp)).ok();
            (tmp.clone(), commit, Some(tmp))
        }
    };
    let dir = match &src.subpath {
        Some(p) => root.join(p),
        None => root.clone(),
    };
    let checkout = Checkout { root, dir, commit, temp };
    if !checkout.dir.is_dir() {
        return Err(Fail::config(format!("no folder {} in {}", src.subpath.as_deref().unwrap_or(""), describe(src))));
    }
    Ok(checkout)
}

fn describe(src: &Source) -> String {
    let base = match &src.kind {
        SourceKind::Git { url, rref: Some(r) } => format!("{url}@{r}"),
        SourceKind::Git { url, rref: None } => url.clone(),
        SourceKind::Local(p) => p.display().to_string(),
    };
    match &src.subpath {
        Some(p) => format!("{base} ({p})"),
        None => base,
    }
}

fn short(commit: &Option<String>) -> String {
    commit.as_deref().map(|c| c[..c.len().min(12)].to_string()).unwrap_or_else(|| "local".into())
}

/// The folder a scope installs into (`<kind>` under it).
fn base(scope: &str, cwd: &Path) -> Result<PathBuf, Fail> {
    match scope {
        "user" => Ok(kodact_config::config_dir()),
        "project" => Ok(kodact_config::project_dir(cwd)),
        other => Err(Fail::usage(format!("invalid --scope {other:?}: expected user or project"))),
    }
}

fn scopes(scope: &Option<String>) -> Vec<String> {
    match scope {
        Some(s) => vec![s.clone()],
        None => vec!["user".into(), "project".into()],
    }
}

fn valid_name(n: &str) -> bool {
    !n.is_empty() && n.len() <= 64 && !n.starts_with('.') && safe_segment(n)
}

/// What a folder holds, for the person to judge before it is installed.
#[derive(Debug, Default)]
struct Review {
    files: usize,
    bytes: u64,
    /// Files that run: scripts by extension, and executables.
    scripts: Vec<String>,
    /// Symbolic links, which are not copied.
    links: Vec<String>,
}

const SCRIPT_EXT: [&str; 12] = ["sh", "bash", "zsh", "py", "js", "mjs", "cjs", "ts", "rb", "pl", "ps1", "exe"];

fn skip_dir(name: &str) -> bool {
    name == ".git" || name == "node_modules"
}

fn review(dir: &Path) -> Review {
    let mut r = Review::default();
    fn walk(root: &Path, d: &Path, r: &mut Review) {
        let Ok(rd) = std::fs::read_dir(d) else { return };
        let mut entries: Vec<_> = rd.flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        for e in entries {
            let p = e.path();
            let rel = p.strip_prefix(root).unwrap_or(&p).to_string_lossy().replace('\\', "/");
            let Ok(meta) = std::fs::symlink_metadata(&p) else { continue };
            if meta.file_type().is_symlink() {
                r.links.push(rel);
            } else if meta.is_dir() {
                if !skip_dir(&e.file_name().to_string_lossy()) {
                    walk(root, &p, r);
                }
            } else if rel != RECORD {
                r.files += 1;
                r.bytes += meta.len();
                let ext = p.extension().map(|x| x.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
                #[cfg(unix)]
                let exec = {
                    use std::os::unix::fs::PermissionsExt;
                    meta.permissions().mode() & 0o111 != 0
                };
                #[cfg(not(unix))]
                let exec = false;
                if exec || SCRIPT_EXT.contains(&ext.as_str()) {
                    r.scripts.push(rel);
                }
            }
        }
    }
    walk(dir, dir, &mut r);
    r
}

fn size(bytes: u64) -> String {
    match bytes {
        b if b >= 1 << 20 => format!("{:.1} MB", b as f64 / (1u64 << 20) as f64),
        b if b >= 1 << 10 => format!("{:.1} KB", b as f64 / 1024.0),
        b => format!("{b} B"),
    }
}

fn print_review(r: &Review) {
    outln!("  files: {} ({})", r.files, size(r.bytes));
    if r.scripts.is_empty() {
        outln!("  scripts: none");
    } else {
        outln!("  {} {}", term::yellow("scripts (they can run on your machine):"), some(&r.scripts, 12));
    }
    if !r.links.is_empty() {
        outln!("  links, not copied: {}", some(&r.links, 6));
    }
}

fn some(items: &[String], max: usize) -> String {
    let mut s = items.iter().take(max).cloned().collect::<Vec<_>>().join(", ");
    if items.len() > max {
        s.push_str(&format!(" and {} more", items.len() - max));
    }
    s
}

/// Copy a folder, without `.git`, `node_modules`, links, the source record, and the
/// top-level folders in `leave_out`.
fn copy_tree(from: &Path, to: &Path, leave_out: &[&str]) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for e in std::fs::read_dir(from)?.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let p = e.path();
        let meta = std::fs::symlink_metadata(&p)?;
        if meta.file_type().is_symlink() || leave_out.contains(&name.as_str()) || name == RECORD {
            continue;
        }
        if meta.is_dir() {
            if !skip_dir(&name) {
                copy_tree(&p, &to.join(&name), &[])?;
            }
        } else {
            std::fs::copy(&p, to.join(&name))?;
        }
    }
    Ok(())
}

/// Ask the person, or take `--yes`. Without a terminal and without `--yes`, nothing is written.
pub fn confirm(question: &str, yes: bool) -> Result<bool, Fail> {
    if yes {
        return Ok(true);
    }
    if !term::get().stdin_tty {
        return Err(Fail::usage("nothing was installed: no terminal to ask on")
            .with_hint("review what is listed above, then run the command again with --yes"));
    }
    print!("{question} [y/N] ");
    let _ = std::io::stdout().flush();
    let mut line = String::new();
    std::io::stdin().read_line(&mut line).map_err(|e| Fail::config(format!("cannot read the answer: {e}")))?;
    Ok(matches!(line.trim().to_ascii_lowercase().as_str(), "y" | "yes"))
}

/// The record written beside what was installed.
fn record(kind: &str, name: &str, src: &Source, commit: &Option<String>, path: &str, entry: Option<&Value>) -> Value {
    let mut r = json!({
        "kind": kind,
        "name": name,
        "path": path,
        "commit": commit,
        "installedAt": chrono::Utc::now().to_rfc3339(),
    });
    match &src.kind {
        SourceKind::Git { url, rref } => {
            r["url"] = json!(url);
            r["ref"] = json!(rref);
        }
        SourceKind::Local(p) => r["folder"] = json!(p),
    }
    if let Some(e) = entry {
        r["entry"] = e.clone();
    }
    r
}

/// Where a record says to fetch from again: the repository (or folder) root.
fn record_source(r: &Value) -> Option<Source> {
    let kind = if let Some(url) = r.get("url").and_then(Value::as_str) {
        SourceKind::Git { url: url.to_string(), rref: r.get("ref").and_then(Value::as_str).map(str::to_string) }
    } else {
        SourceKind::Local(PathBuf::from(r.get("folder")?.as_str()?))
    };
    Some(Source { kind, subpath: None })
}

fn read_record(dir: &Path) -> Option<Value> {
    serde_json::from_str(&std::fs::read_to_string(dir.join(RECORD)).ok()?).ok()
}

/// Put `from` at `target` through a sibling folder, so a failed copy leaves the old one.
/// Each file's SHA-256, so an update can tell what the person changed since. The record aside.
fn sums(dir: &Path) -> BTreeMap<String, String> {
    use sha2::{Digest, Sha256};
    let sum = |f: &String| std::fs::read(dir.join(f)).map(|b| format!("{:x}", Sha256::digest(b)));
    files(dir).into_iter().filter_map(|f| sum(&f).ok().map(|s| (f, s))).collect()
}

/// The files changed, added or removed since the install. `None` for one made before sums were kept.
fn edited(dir: &Path, rec: &Value) -> Option<Vec<String>> {
    let was: BTreeMap<String, String> = serde_json::from_value(rec.get("sums")?.clone()).ok()?;
    let now = sums(dir);
    let all: BTreeSet<&String> = was.keys().chain(now.keys()).collect();
    Some(all.into_iter().filter(|f| was.get(*f) != now.get(*f)).cloned().collect())
}

fn place(target: &Path, rec: &Value, fill: impl FnOnce(&Path) -> std::io::Result<()>) -> Result<(), Fail> {
    let parent = target.parent().unwrap_or(target);
    let name = target.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let staging = parent.join(format!(".{name}.installing-{}", uuid::Uuid::new_v4()));
    let io = |e: std::io::Error| Fail::config(format!("cannot install into {}: {e}", target.display()));
    let result = (|| {
        std::fs::create_dir_all(parent)?;
        fill(&staging)?;
        let mut rec = rec.clone();
        rec["sums"] = json!(sums(&staging));
        std::fs::write(staging.join(RECORD), serde_json::to_string_pretty(&rec).unwrap_or_default())?;
        if target.exists() {
            std::fs::remove_dir_all(target)?;
        }
        std::fs::rename(&staging, target)
    })();
    if result.is_err() {
        let _ = std::fs::remove_dir_all(&staging);
    }
    result.map_err(io)
}

// ---- skills ----

struct FoundSkill {
    name: String,
    description: String,
    dir: PathBuf,
    allowed_tools: Option<String>,
}

/// Every `SKILL.md` folder under `dir` (a folder that has one is not looked into further).
fn find_skills(dir: &Path) -> Vec<FoundSkill> {
    fn walk(d: &Path, depth: usize, out: &mut Vec<FoundSkill>) {
        if let Ok(text) = std::fs::read_to_string(d.join("SKILL.md")) {
            let (fm, _) = kodact_agents::frontmatter::parse(&text);
            let folder = d.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let allowed =
                fm.list("allowed-tools").map(|l| l.join(", ")).or_else(|| fm.text("allowed-tools").map(String::from));
            out.push(FoundSkill {
                name: fm.text("name").filter(|n| !n.is_empty()).map(String::from).unwrap_or(folder),
                description: fm.text("description").unwrap_or_default().lines().next().unwrap_or_default().to_string(),
                dir: d.to_path_buf(),
                allowed_tools: allowed.filter(|a| !a.is_empty()),
            });
            return;
        }
        if depth == 0 {
            return;
        }
        let Ok(rd) = std::fs::read_dir(d) else { return };
        let mut dirs: Vec<PathBuf> = rd
            .flatten()
            .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
            .filter(|e| {
                let n = e.file_name().to_string_lossy().into_owned();
                !n.starts_with('.') && !skip_dir(&n) && n != "target"
            })
            .map(|e| e.path())
            .collect();
        dirs.sort();
        for d in dirs {
            walk(&d, depth - 1, out);
        }
    }
    let mut out = vec![];
    walk(dir, 6, &mut out);
    out
}

/// Pick from what a source offers: the names asked for, all of them, or the only one.
fn pick<'a, T>(
    found: &'a [T],
    name: impl Fn(&T) -> &str,
    asked: &[String],
    all: bool,
    what: &str,
    flag: &str,
) -> Result<Vec<&'a T>, Fail> {
    let names = || found.iter().map(|f| format!("  {}", name(f))).collect::<Vec<_>>().join("\n");
    if !asked.is_empty() {
        let mut out = vec![];
        for a in asked {
            match found.iter().find(|f| name(f) == a) {
                Some(f) => out.push(f),
                None => {
                    return Err(Fail::usage(format!("no {what} named {a:?} here. It has:\n{}", names())));
                }
            }
        }
        return Ok(out);
    }
    if all || found.len() == 1 {
        return Ok(found.iter().collect());
    }
    Err(Fail::usage(format!("this source has {} {what}s:\n{}", found.len(), names()))
        .with_hint(format!("pick with {flag} <name> (repeatable), or --all")))
}

pub fn run_skill(action: SkillAction) -> Result<i32, Fail> {
    let cwd = std::env::current_dir().map_err(|e| Fail::config(format!("cannot read the current directory: {e}")))?;
    match action {
        SkillAction::Add { source, skill, all, scope, yes, force } => {
            let src = parse_source(&source, &cwd).map_err(Fail::usage)?;
            let co = fetch(&src)?;
            let found = find_skills(&co.dir);
            if found.is_empty() {
                return Err(Fail::config(format!("no SKILL.md in {}", describe(&src))));
            }
            let chosen = pick(&found, |f| f.name.as_str(), &skill, all, "skill", "--skill")?;
            let into = base(&scope, &cwd)?.join("skills");
            for s in &chosen {
                if !valid_name(&s.name) {
                    return Err(Fail::config(format!(
                        "skill name {:?}: use letters, digits, '-', '_' and '.'",
                        s.name
                    )));
                }
                let target = into.join(&s.name);
                if target.exists() && !force {
                    let ours = read_record(&target).is_some();
                    return Err(Fail::usage(format!("skill {} is already at {}", s.name, target.display())).with_hint(
                        if ours {
                            format!("`kodact skill update {}` fetches a newer version; --force replaces it", s.name)
                        } else {
                            "it was not installed by `kodact skill add`; --force replaces it".into()
                        },
                    ));
                }
            }
            outln!("From {} at {}:", describe(&src), short(&co.commit));
            for s in &chosen {
                outln!("\n{} - {}", s.name, if s.description.is_empty() { "(no description)" } else { &s.description });
                print_review(&review(&s.dir));
                if let Some(t) = &s.allowed_tools {
                    outln!("  {} {t}", term::yellow("tools it may use without asking:"));
                }
                outln!("  installs to: {}", into.join(&s.name).display());
            }
            outln!();
            let n = chosen.len();
            if !confirm(&format!("Install {n} skill{}?", if n == 1 { "" } else { "s" }), yes)? {
                outln!("Nothing was installed.");
                return Ok(exit::FAILED);
            }
            for s in chosen {
                let rel = s.dir.strip_prefix(&co.root).unwrap_or(Path::new("")).to_string_lossy().replace('\\', "/");
                let rec = record("skill", &s.name, &src, &co.commit, &rel, None);
                place(&into.join(&s.name), &rec, |to| copy_tree(&s.dir, to, &[]))?;
                outln!("Installed skill {} ({scope}): {}", s.name, into.join(&s.name).display());
            }
            outln!("New sessions load it; in a running one, /reload-skills.");
            Ok(exit::OK)
        }
        SkillAction::List => {
            let mut any = false;
            for scope in ["user", "project"] {
                let dir = base(scope, &cwd)?.join("skills");
                let Ok(rd) = std::fs::read_dir(&dir) else { continue };
                let mut names: Vec<PathBuf> =
                    rd.flatten().map(|e| e.path()).filter(|p| p.join("SKILL.md").is_file()).collect();
                names.sort();
                for p in names {
                    any = true;
                    let name = p.file_name().unwrap_or_default().to_string_lossy();
                    let from = match read_record(&p) {
                        Some(r) => format!(
                            "{} at {}",
                            r.get("url").or(r.get("folder")).and_then(Value::as_str).unwrap_or("?"),
                            short(&r.get("commit").and_then(Value::as_str).map(String::from))
                        ),
                        None => "added by hand".into(),
                    };
                    outln!("{name} ({scope}) - {from}");
                }
            }
            if !any {
                outln!("No skills installed. Add one with `kodact skill add owner/repo[/path]`.");
            }
            Ok(exit::OK)
        }
        SkillAction::Update { name, scope, yes, force } => {
            update_all("skill", "skills", name, &scope, (yes, force), &cwd)
        }
        SkillAction::Remove { name, scope, force } => remove("skill", "skills", &name, &scope, force, &cwd),
    }
}

/// The installed copies of `kind` with a record, by scope.
fn installed(folder: &str, scope: &Option<String>, cwd: &Path) -> Result<Vec<(String, PathBuf, Value)>, Fail> {
    let mut out = vec![];
    for s in scopes(scope) {
        let dir = base(&s, cwd)?.join(folder);
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        let mut paths: Vec<PathBuf> = rd.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
        paths.sort();
        for p in paths {
            if let Some(r) = read_record(&p) {
                out.push((s.clone(), p, r));
            }
        }
    }
    Ok(out)
}

fn update_all(
    kind: &str,
    folder: &str,
    name: Option<String>,
    scope: &Option<String>,
    (yes, force): (bool, bool),
    cwd: &Path,
) -> Result<i32, Fail> {
    let mut list = installed(folder, scope, cwd)?;
    if let Some(n) = &name {
        list.retain(|(_, p, _)| p.file_name().is_some_and(|f| f.to_string_lossy() == *n));
        if list.is_empty() {
            return Err(Fail::usage(format!("no {kind} named {n} installed with `kodact {kind} add`")));
        }
    }
    if list.is_empty() {
        outln!("No {kind}s installed with `kodact {kind} add`.");
        return Ok(exit::OK);
    }
    let mut failed = false;
    for (scope, target, rec) in list {
        let label = target.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let Some(src) = record_source(&rec) else {
            eprintln!("kodact: {label}: its source record can't be read; remove and add it again");
            failed = true;
            continue;
        };
        let co = match fetch(&src) {
            Ok(c) => c,
            Err(e) => {
                eprintln!("kodact: {label}: {}", e.message);
                failed = true;
                continue;
            }
        };
        let path = rec.get("path").and_then(Value::as_str).unwrap_or_default();
        let from = co.root.join(path);
        let old = rec.get("commit").and_then(Value::as_str).map(String::from);
        if co.commit.is_some() && co.commit == old {
            outln!("{label} ({scope}) is up to date at {}.", short(&old));
            continue;
        }
        if !from.is_dir() {
            eprintln!("kodact: {label}: {path} is no longer in {}", describe(&src));
            failed = true;
            continue;
        }
        let staged = kodact_config::cache_dir().join("install").join(uuid::Uuid::new_v4().to_string());
        let fill = |to: &Path| -> std::io::Result<()> {
            if kind == "plugin" {
                fill_plugin(&from, to, rec.get("entry"))
            } else {
                copy_tree(&from, to, &[])
            }
        };
        fill(&staged).map_err(|e| Fail::config(format!("cannot copy {label}: {e}")))?;
        let changes = diff(&target, &staged);
        // A hook or server the update brings runs on its own from the next session: it is shown.
        let runs =
            |dir: &Path| kodact_agents::plugins::load_plugin(dir).map(|p| runs_by_itself(&p)).unwrap_or_default();
        let had = if kind == "plugin" { runs(&target) } else { vec![] };
        let new: Vec<String> =
            if kind == "plugin" { runs(&staged).into_iter().filter(|l| !had.contains(l)).collect() } else { vec![] };
        let _ = std::fs::remove_dir_all(&staged);
        if changes.is_empty() {
            outln!("{label} ({scope}) has no changes ({} -> {}).", short(&old), short(&co.commit));
            continue;
        }
        outln!("{label} ({scope}): {} -> {}", short(&old), short(&co.commit));
        outln!("  changed: {}", some(&changes, 20));
        for line in &new {
            outln!("  {} {line}", term::yellow("new:"));
        }
        let r = review(&from);
        if !r.scripts.is_empty() {
            outln!("  {} {}", term::yellow("scripts:"), some(&r.scripts, 12));
        }
        let own = edited(&target, &rec).unwrap_or_default();
        if !own.is_empty() {
            outln!("  {} {}", term::yellow("you changed, and the update replaces:"), some(&own, 12));
            if yes && !force {
                eprintln!("kodact: {label} was left as it was: it holds your own changes (--force replaces them)");
                failed = true;
                continue;
            }
        }
        if !confirm(&format!("Update {label}?"), yes || force)? {
            outln!("{label} was left as it was.");
            continue;
        }
        let entry = rec.get("entry").cloned();
        let new_rec = record(kind, &label, &src, &co.commit, path, entry.as_ref());
        place(&target, &new_rec, fill)?;
        outln!("Updated {kind} {label} ({scope}) to {}.", short(&co.commit));
    }
    Ok(if failed { exit::FAILED } else { exit::OK })
}

/// The files in a folder, by their path in it (the record aside).
fn files(root: &Path) -> BTreeSet<String> {
    fn walk(root: &Path, d: &Path, out: &mut BTreeSet<String>) {
        let Ok(rd) = std::fs::read_dir(d) else { return };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                walk(root, &p, out);
            } else {
                let rel = p.strip_prefix(root).unwrap_or(&p).to_string_lossy().replace('\\', "/");
                if rel != RECORD {
                    out.insert(rel);
                }
            }
        }
    }
    let mut out = BTreeSet::new();
    walk(root, root, &mut out);
    out
}

/// Files added, removed or changed between two folders (the record aside).
fn diff(a: &Path, b: &Path) -> Vec<String> {
    let (fa, fb) = (files(a), files(b));
    let mut out = vec![];
    for f in fa.union(&fb) {
        match (fa.contains(f), fb.contains(f)) {
            (true, false) => out.push(format!("-{f}")),
            (false, true) => out.push(format!("+{f}")),
            _ if std::fs::read(a.join(f)).ok() != std::fs::read(b.join(f)).ok() => out.push(f.clone()),
            _ => {}
        }
    }
    out
}

fn remove(kind: &str, folder: &str, name: &str, scope: &Option<String>, force: bool, cwd: &Path) -> Result<i32, Fail> {
    // One folder's name: `../../project --force` removed the project, `..` KodAct's own folder.
    let mut parts = Path::new(name).components();
    let one = matches!((parts.next(), parts.next()), (Some(std::path::Component::Normal(n)), None) if n == name);
    if !one {
        return Err(Fail::usage(format!("{name:?} is not the name of a {kind}: `kodact {kind} list` shows them")));
    }
    let mut removed = vec![];
    for s in scopes(scope) {
        let target = base(&s, cwd)?.join(folder).join(name);
        if !target.is_dir() {
            continue;
        }
        if read_record(&target).is_none() && !force {
            return Err(Fail::usage(format!("{} was not installed with `kodact {kind} add`", target.display()))
                .with_hint("--force removes it anyway"));
        }
        std::fs::remove_dir_all(&target)
            .map_err(|e| Fail::config(format!("cannot remove {}: {e}", target.display())))?;
        if kind == "plugin" {
            set_plugin_dir(&s, cwd, &target, false)?;
        }
        removed.push(format!("{s} ({})", target.display()));
    }
    if removed.is_empty() {
        eprintln!("kodact: no {kind} named {name} in {} scope", scopes(scope).join(" or "));
        return Ok(exit::FAILED);
    }
    outln!("Removed {kind} {name} from {}", removed.join(" and "));
    Ok(exit::OK)
}

// ---- plugins ----

/// A plugin a source offers.
struct Offered {
    name: String,
    description: String,
    /// Its folder in a clone (or a source to fetch it from).
    from: PluginFrom,
    /// A marketplace entry, when the marketplace (not the plugin) describes it.
    entry: Option<Value>,
}

enum PluginFrom {
    Here(PathBuf),
    Remote(Source),
}

const MANIFESTS: [&str; 3] = [".kodact-plugin/plugin.json", ".claude-plugin/plugin.json", "plugin.json"];
const MARKETPLACES: [&str; 2] = [".kodact-plugin/marketplace.json", ".claude-plugin/marketplace.json"];
const COMPONENTS: [&str; 4] = ["commands", "agents", "skills", "output-styles"];

fn read_json(p: &Path) -> Option<Value> {
    serde_json::from_str(&std::fs::read_to_string(p).ok()?).ok()
}

fn manifest_of(dir: &Path) -> Option<Value> {
    MANIFESTS.iter().find_map(|m| read_json(&dir.join(m)))
}

/// What a source offers: the plugins its marketplace lists, or the plugin it is.
fn offered(dir: &Path) -> Result<Vec<Offered>, Fail> {
    if let Some(market) = MARKETPLACES.iter().find_map(|m| read_json(&dir.join(m))) {
        let root =
            market.pointer("/metadata/pluginRoot").and_then(Value::as_str).unwrap_or("").trim_start_matches("./");
        let mut out = vec![];
        for e in market.get("plugins").and_then(Value::as_array).cloned().unwrap_or_default() {
            let name = e.get("name").and_then(Value::as_str).unwrap_or_default().to_string();
            let description = e.get("description").and_then(Value::as_str).unwrap_or_default().to_string();
            let from = match e.get("source") {
                Some(Value::String(rel)) => {
                    let rel = rel.trim_start_matches("./");
                    let rel = if rel.is_empty() || root.is_empty() { rel.to_string() } else { format!("{root}/{rel}") };
                    if rel.split('/').any(|p| p == "..") {
                        continue;
                    }
                    PluginFrom::Here(dir.join(rel))
                }
                Some(Value::Object(o)) => {
                    let s = |k: &str| o.get(k).and_then(Value::as_str).map(str::to_string);
                    let url = match s("source").as_deref() {
                        Some("github") => s("repo").map(|r| format!("https://github.com/{r}.git")),
                        Some("url") | Some("git") | Some("git-subdir") => s("url"),
                        _ => None,
                    };
                    let Some(url) = url else {
                        out.push(Offered { name, description, from: PluginFrom::Here(PathBuf::new()), entry: None });
                        continue;
                    };
                    let kind = SourceKind::Git { url, rref: s("ref").or_else(|| s("sha")) };
                    PluginFrom::Remote(Source { kind, subpath: s("path").and_then(non_empty) })
                }
                _ => continue,
            };
            // Described by the marketplace, not by a manifest of its own.
            let inline = e.get("strict") == Some(&Value::Bool(false));
            out.push(Offered { name, description, from, entry: inline.then_some(e) });
        }
        return Ok(out);
    }
    let manifest = manifest_of(dir);
    let has_parts = COMPONENTS.iter().any(|c| dir.join(c).is_dir()) || dir.join("hooks/hooks.json").is_file();
    if manifest.is_none() && !has_parts {
        return Err(Fail::config(format!(
            "{} has no plugin: no marketplace.json, plugin.json, or commands/agents/skills/hooks",
            dir.display()
        ))
        .with_hint("for a folder of skills, use `kodact skill add`"));
    }
    let m = manifest.unwrap_or(Value::Null);
    let name = m
        .get("name")
        .and_then(Value::as_str)
        .map(String::from)
        .or_else(|| dir.file_name().map(|n| n.to_string_lossy().into_owned()))
        .unwrap_or_default();
    let description = m.get("description").and_then(Value::as_str).unwrap_or_default().to_string();
    Ok(vec![Offered { name, description, from: PluginFrom::Here(dir.to_path_buf()), entry: None }])
}

/// Copy a plugin's folder to `to`. A marketplace entry that describes the plugin itself
/// (`strict: false`) becomes its manifest, and of the kinds it lists, only what it lists is copied.
fn fill_plugin(from: &Path, to: &Path, entry: Option<&Value>) -> std::io::Result<()> {
    let Some(e) = entry else { return copy_tree(from, to, &[]) };
    let listed = |kind: &str| -> Vec<String> {
        match e.get(kind) {
            Some(Value::String(p)) => vec![p.clone()],
            Some(Value::Array(a)) => a.iter().filter_map(Value::as_str).map(String::from).collect(),
            _ => vec![],
        }
    };
    let kinds: Vec<&str> = COMPONENTS.iter().copied().filter(|k| !listed(k).is_empty()).collect();
    copy_tree(from, to, &kinds)?;
    let mut manifest = json!({});
    for key in ["name", "description", "version", "author", "hooks", "mcpServers"] {
        if let Some(v) = e.get(key) {
            manifest[key] = v.clone();
        }
    }
    for kind in kinds {
        let mut extra = vec![];
        for p in listed(kind) {
            let rel = p.trim_start_matches("./").trim_end_matches('/');
            if rel.split('/').any(|s| s == "..") {
                continue;
            }
            let src = from.join(rel);
            let dst = to.join(rel);
            if src.is_dir() {
                copy_tree(&src, &dst, &[])?;
            } else if src.is_file() {
                std::fs::create_dir_all(dst.parent().unwrap_or(to))?;
                std::fs::copy(&src, &dst)?;
            }
            // Under the kind's own folder it loads as it is; elsewhere the manifest names it.
            if !rel.starts_with(&format!("{kind}/")) {
                extra.push(json!(format!("./{rel}")));
            }
        }
        if !extra.is_empty() {
            manifest[kind] = json!(extra);
        }
    }
    std::fs::create_dir_all(to.join(".kodact-plugin"))?;
    std::fs::write(to.join(".kodact-plugin/plugin.json"), serde_json::to_string_pretty(&manifest).unwrap_or_default())
}

/// What an installed plugin would do, read from a staged copy.
fn print_plugin(staged: &Path) {
    let Ok(p) = kodact_agents::plugins::load_plugin(staged) else { return };
    for kind in COMPONENTS {
        let mut names = vec![];
        for d in p.component_dirs(kind) {
            let named = |p: &Path| p.file_stem().map(|n| n.to_string_lossy().into_owned());
            if kind != "skills" {
                names.extend(kodact_agents::Plugin::md_files(&d).iter().filter_map(|f| named(f)));
            } else if d.join("SKILL.md").is_file() {
                names.extend(named(&d));
            } else {
                let dirs = std::fs::read_dir(&d).into_iter().flatten().flatten().map(|e| e.path());
                names.extend(dirs.filter(|d| d.join("SKILL.md").is_file()).filter_map(|d| named(&d)));
            }
        }
        if d_root_skill(staged, kind) {
            names.push(p.name.clone());
        }
        if !names.is_empty() {
            names.sort();
            outln!("  {kind}: {}", some(&names, 12));
        }
    }
    for line in runs_by_itself(&p) {
        outln!("  {line}");
    }
    for e in p.problems() {
        outln!("  {} {e}", term::yellow("problem:"));
    }
}

/// What a plugin runs without being asked: its hooks and MCP servers, a line for each.
fn runs_by_itself(p: &kodact_agents::Plugin) -> Vec<String> {
    let mut out = vec![];
    let hooks = p.hooks().unwrap_or_default();
    for (event, list) in hooks.as_object().into_iter().flatten() {
        let hooks = list.as_array().into_iter().flatten().filter_map(|m| m.get("hooks")?.as_array()).flatten();
        for h in hooks {
            let run = h.get("command").or_else(|| h.get("url")).and_then(Value::as_str).unwrap_or("?");
            let line = run.lines().next().unwrap_or_default().replace(&p.dir.display().to_string(), "<plugin>");
            let more = if run.lines().count() > 1 { " …" } else { "" };
            out.push(format!("{} on {event}, {line}{more}", term::yellow("hook (runs on its own):")));
        }
    }
    if let Some(m) = p.mcp_config().and_then(|t| serde_json::from_str::<Value>(&t).ok()) {
        if let Some(servers) = m.get("mcpServers").and_then(Value::as_object) {
            for (n, c) in servers {
                let how = match c.get("command").and_then(Value::as_str) {
                    Some(cmd) => {
                        let args: Vec<&str> = c
                            .get("args")
                            .and_then(Value::as_array)
                            .map(|a| a.iter().filter_map(Value::as_str).collect())
                            .unwrap_or_default();
                        format!("runs {cmd} {}", args.join(" "))
                    }
                    None => format!("connects to {}", c.get("url").and_then(Value::as_str).unwrap_or("?")),
                };
                out.push(format!("{} {n}, {}", term::yellow("MCP server:"), how.trim_end()));
            }
        }
    }
    out
}

fn d_root_skill(dir: &Path, kind: &str) -> bool {
    kind == "skills" && dir.join("SKILL.md").is_file()
}

/// Add or remove a plugin folder in the scope's `pluginDirs` setting.
fn set_plugin_dir(scope: &str, cwd: &Path, dir: &Path, add: bool) -> Result<(), Fail> {
    let (file, entry) = match scope {
        "user" => (kodact_config::config_dir().join("settings.json"), dir.display().to_string()),
        _ => {
            let rel = dir.strip_prefix(cwd).map(|r| r.to_string_lossy().replace('\\', "/"));
            (kodact_config::project_dir(cwd).join("settings.json"), rel.unwrap_or_else(|_| dir.display().to_string()))
        }
    };
    let current = read_json(&file).unwrap_or(json!({}));
    let mut dirs: Vec<Value> = current.get("pluginDirs").and_then(Value::as_array).cloned().unwrap_or_default();
    let had = dirs.iter().any(|d| d.as_str() == Some(&entry));
    if add == had {
        return Ok(());
    }
    if add {
        dirs.push(json!(entry));
    } else {
        dirs.retain(|d| d.as_str() != Some(&entry));
    }
    kodact_config::write_setting(&file, &["pluginDirs"], json!(dirs))
        .map_err(|e| Fail::config(format!("cannot write {}: {e}", file.display())))
}

pub fn run_plugin(action: PluginAction) -> Result<i32, Fail> {
    let cwd = std::env::current_dir().map_err(|e| Fail::config(format!("cannot read the current directory: {e}")))?;
    let cwd = kodact_platform::path::canonicalize(&cwd).unwrap_or(cwd);
    match action {
        PluginAction::Add { source, plugin, all, scope, yes, force } => {
            let src = parse_source(&source, &cwd).map_err(Fail::usage)?;
            let co = fetch(&src)?;
            let offers = offered(&co.dir)?;
            if offers.is_empty() {
                return Err(Fail::config(format!("the marketplace in {} lists no plugins", describe(&src))));
            }
            let chosen = pick(&offers, |o| o.name.as_str(), &plugin, all, "plugin", "--plugin")?;
            let into = base(&scope, &cwd)?.join("plugins");
            // Fetch the plugins that live elsewhere, and stage each copy to show what it holds.
            let mut staged = vec![];
            let mut keep = vec![];
            for o in &chosen {
                if !valid_name(&o.name) {
                    return Err(Fail::config(format!(
                        "plugin name {:?}: use letters, digits, '-', '_' and '.'",
                        o.name
                    )));
                }
                let target = into.join(&o.name);
                if target.exists() && !force {
                    return Err(Fail::usage(format!("plugin {} is already at {}", o.name, target.display()))
                        .with_hint(format!(
                            "`kodact plugin update {}` fetches a newer version; --force replaces it",
                            o.name
                        )));
                }
                let (dir, rec_src, commit, path) = match &o.from {
                    PluginFrom::Here(d) if d.as_os_str().is_empty() => {
                        return Err(Fail::config(format!(
                            "plugin {}: its source kind isn't supported (git repositories only)",
                            o.name
                        )))
                    }
                    PluginFrom::Here(d) => {
                        let rel =
                            d.strip_prefix(&co.root).unwrap_or(Path::new("")).to_string_lossy().replace('\\', "/");
                        (d.clone(), src.clone(), co.commit.clone(), rel)
                    }
                    PluginFrom::Remote(s) => {
                        let inner = fetch(s)?;
                        let rel = s.subpath.clone().unwrap_or_default();
                        let out = (
                            inner.dir.clone(),
                            Source { kind: s.kind.clone(), subpath: None },
                            inner.commit.clone(),
                            rel,
                        );
                        keep.push(inner);
                        out
                    }
                };
                if !dir.is_dir() {
                    return Err(Fail::config(format!("plugin {}: {} is not in the source", o.name, path)));
                }
                let stage =
                    kodact_config::cache_dir().join("install").join(uuid::Uuid::new_v4().to_string()).join(&o.name);
                fill_plugin(&dir, &stage, o.entry.as_ref())
                    .map_err(|e| Fail::config(format!("cannot copy plugin {}: {e}", o.name)))?;
                staged.push((o, stage, dir, rec_src, commit, path));
            }
            outln!("From {} at {}:", describe(&src), short(&co.commit));
            for (o, stage, ..) in &staged {
                outln!("\n{} - {}", o.name, if o.description.is_empty() { "(no description)" } else { &o.description });
                print_plugin(stage);
                print_review(&review(stage));
                outln!("  installs to: {}", into.join(&o.name).display());
            }
            outln!();
            let n = staged.len();
            let stages: Vec<PathBuf> = staged.iter().map(|s| s.1.parent().unwrap_or(&s.1).to_path_buf()).collect();
            let cleanup = || stages.iter().for_each(|s| drop(std::fs::remove_dir_all(s)));
            let go = confirm(&format!("Install {n} plugin{}?", if n == 1 { "" } else { "s" }), yes);
            if !matches!(go, Ok(true)) {
                cleanup();
                go?;
                outln!("Nothing was installed.");
                return Ok(exit::FAILED);
            }
            for (o, stage, _, rec_src, commit, path) in &staged {
                let target = into.join(&o.name);
                let rec = record("plugin", &o.name, rec_src, commit, path, o.entry.as_ref());
                if let Err(e) = place(&target, &rec, |to| copy_tree(stage, to, &[])) {
                    cleanup();
                    return Err(e);
                }
                set_plugin_dir(&scope, &cwd, &target, true)?;
                outln!("Installed plugin {} ({scope}): {}", o.name, target.display());
            }
            cleanup();
            outln!("New sessions load it; in a running one, /reload-plugins.");
            Ok(exit::OK)
        }
        PluginAction::List => {
            let list = installed("plugins", &None, &cwd)?;
            if list.is_empty() {
                outln!("No plugins installed. Add one with `kodact plugin add owner/repo`.");
            }
            for (scope, p, r) in list {
                outln!(
                    "{} ({scope}) - {} at {}",
                    p.file_name().unwrap_or_default().to_string_lossy(),
                    r.get("url").or(r.get("folder")).and_then(Value::as_str).unwrap_or("?"),
                    short(&r.get("commit").and_then(Value::as_str).map(String::from))
                );
            }
            Ok(exit::OK)
        }
        PluginAction::Update { name, scope, yes, force } => {
            update_all("plugin", "plugins", name, &scope, (yes, force), &cwd)
        }
        PluginAction::Remove { name, scope, force } => remove("plugin", "plugins", &name, &scope, force, &cwd),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn git(url: &str, rref: Option<&str>, sub: Option<&str>) -> Source {
        Source {
            kind: SourceKind::Git { url: url.into(), rref: rref.map(String::from) },
            subpath: sub.map(String::from),
        }
    }

    #[test]
    fn sources_are_read_as_people_write_them() {
        let cwd = Path::new("/nonexistent-cwd");
        let gh = "https://github.com/anthropics/skills.git";
        assert_eq!(parse_source("anthropics/skills", cwd).unwrap(), git(gh, None, None));
        assert_eq!(parse_source("anthropics/skills/skills/pdf", cwd).unwrap(), git(gh, None, Some("skills/pdf")));
        assert_eq!(parse_source("anthropics/skills@v1.2", cwd).unwrap(), git(gh, Some("v1.2"), None));
        assert_eq!(
            parse_source("https://github.com/anthropics/skills/tree/main/skills/pdf", cwd).unwrap(),
            git(gh, Some("main"), Some("skills/pdf"))
        );
        assert_eq!(
            parse_source("https://github.com/anthropics/skills/blob/main/skills/pdf/SKILL.md", cwd).unwrap(),
            git(gh, Some("main"), Some("skills/pdf"))
        );
        assert_eq!(parse_source("https://github.com/anthropics/skills/", cwd).unwrap(), git(gh, None, None));
        assert_eq!(
            parse_source("https://gitlab.com/a/b.git", cwd).unwrap(),
            git("https://gitlab.com/a/b.git", None, None)
        );
        assert_eq!(parse_source("git@github.com:a/b.git", cwd).unwrap(), git("git@github.com:a/b.git", None, None));
        for bad in ["", "skills", "a/../b", "./missing", "https://github.com/a/b/tree/main/../x", "a b/c"] {
            assert!(parse_source(bad, cwd).is_err(), "{bad}");
        }
        let d = std::env::temp_dir();
        let local = parse_source(&d.display().to_string(), cwd).unwrap();
        assert!(matches!(local.kind, SourceKind::Local(_)));
    }
}
