use crate::shell::split_compound;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PermissionMode {
    /// Ask for anything that is not read-only (`manual` is an alias).
    #[default]
    Default,
    AcceptEdits,
    Plan,
    /// Never prompt; anything that would ask is denied.
    DontAsk,
    BypassPermissions,
    /// Allow routine work, ask for risky commands (rule-based in KodAct).
    Auto,
}

impl PermissionMode {
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "default" | "manual" => PermissionMode::Default,
            "acceptEdits" => PermissionMode::AcceptEdits,
            "plan" => PermissionMode::Plan,
            "dontAsk" => PermissionMode::DontAsk,
            "bypassPermissions" => PermissionMode::BypassPermissions,
            "auto" => PermissionMode::Auto,
            _ => return None,
        })
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            PermissionMode::Default => "default",
            PermissionMode::AcceptEdits => "acceptEdits",
            PermissionMode::Plan => "plan",
            PermissionMode::DontAsk => "dontAsk",
            PermissionMode::BypassPermissions => "bypassPermissions",
            PermissionMode::Auto => "auto",
        }
    }

    /// Human-readable mode name for the TUI and LLM notifications.
    pub fn label(&self) -> &'static str {
        match self {
            PermissionMode::Default => "Manual",
            PermissionMode::AcceptEdits => "Accept edits",
            PermissionMode::Plan => "Plan",
            PermissionMode::DontAsk => "Don't ask",
            PermissionMode::BypassPermissions => "Dangerous",
            PermissionMode::Auto => "Auto",
        }
    }

    /// Short behavioral definition shown to the user and injected into LLM reminders.
    pub fn definition(&self) -> &'static str {
        match self {
            PermissionMode::Default => "Reads and searches freely; asks before editing files or running shell commands.",
            PermissionMode::AcceptEdits => {
                "Reads and edits files in the project automatically; asks before running shell commands."
            }
            PermissionMode::Plan => {
                "Reads anything (the project, the rest of the machine, the web) and plans; cannot edit files or run commands that change anything until the plan is approved."
            }
            PermissionMode::DontAsk => {
                "Never prompts; reads and pre-allowed tools run, and anything that would ask is denied."
            }
            PermissionMode::BypassPermissions => {
                "Runs all tools, file edits, and shell commands without asking for confirmation."
            }
            PermissionMode::Auto => {
                "Does the job without asking; stops only before damage (deletes, sudo, history rewrites, writes outside the project and /tmp, secrets) or something leaving your machine (push, publish, uploads, ssh). MCP tools run, unless their server marks them destructive."
            }
        }
    }

    /// Ultra-concise capability tag shown in compact UI chrome.
    pub fn short_rule(&self) -> &'static str {
        match self {
            PermissionMode::Default => "asks edits & shell",
            PermissionMode::AcceptEdits => "auto-edits · asks shell",
            PermissionMode::Auto => "asks before damage or sending out",
            PermissionMode::Plan => "read-only",
            PermissionMode::DontAsk => "denies unallowed",
            PermissionMode::BypassPermissions => "no prompts",
        }
    }

    /// The Shift+Tab cycle in the TUI.
    /// Shift+Tab: Manual, Auto, Plan (and Dangerous when it may be used). Accept edits is not
    /// in the cycle: a host or setting can still start a session in it, and the cycle goes on
    /// to Auto from there.
    pub fn next(&self, bypass_available: bool) -> Self {
        match self {
            PermissionMode::Default => PermissionMode::Auto,
            PermissionMode::AcceptEdits => PermissionMode::Auto,
            PermissionMode::Auto => PermissionMode::Plan,
            PermissionMode::Plan if bypass_available => PermissionMode::BypassPermissions,
            _ => PermissionMode::Default,
        }
    }
}

const RISKY: &[&str] = &[
    "sudo ",
    "rm -rf",
    "rm -fr",
    "mkfs",
    "dd ",
    "chmod -R",
    "chown -R",
    "git push",
    "git reset --hard",
    "git clean",
    "curl ",
    "wget ",
    "ssh ",
    "scp ",
    "npm publish",
    "cargo publish",
    "docker ",
    "kubectl ",
    "shutdown",
    "reboot",
    "> /dev/",
    ":(){",
];

/// In `Auto` mode, allow all commands except destructive/risky ones (removals,
/// privilege escalation, force-pushes, raw device writes).
pub fn auto_mode_allows(command: &str) -> bool {
    let parts = split_compound(command);
    !parts.is_empty() && parts.iter().all(|p| part_allowed(p.trim(), 0))
}

/// Programs that remove files or what is in them, on Unix and on Windows (cmd and
/// PowerShell, whose names are case-insensitive): Auto asks before each.
const REMOVERS: &[&str] = &[
    "rm",
    "rmdir",
    "unlink",
    "shred",
    "sudo",
    "su",
    "mkfs",
    "dd",
    "del",
    "erase",
    "rd",
    "remove-item",
    "ri",
    "clear-content",
    "clc",
    "format",
    "takeown",
    "icacls",
];

/// Shells that run a command given as an argument: what they run is checked too.
const WRAPPERS: &[&str] = &["powershell", "pwsh", "cmd", "bash", "sh"];

fn program(word: &str) -> String {
    let w = word.trim_matches(['"', '\'', '&', '(']).to_ascii_lowercase();
    let base = w.rsplit(['/', '\\']).next().unwrap_or(&w).to_string();
    base.strip_suffix(".exe").map(str::to_string).unwrap_or(base)
}

/// `pattern` appears in `part` as its own word, not inside one: `dd ` in
/// `pptx_tool.py add deck.pptx` is no disk copy, `curl ` in `--curly` no fetch.
fn has_word(part: &str, pattern: &str) -> bool {
    part.match_indices(pattern).any(|(i, _)| {
        part[..i]
            .chars()
            .next_back()
            .is_none_or(|c| c.is_whitespace() || matches!(c, ';' | '|' | '&' | '(' | '`' | '"' | '\''))
    })
}

/// Shell words of one command part, unquoted: `git 'filter-branch'` is `git filter-branch`. A
/// backslash escapes the next character outside single quotes.
fn shell_words(part: &str) -> Vec<String> {
    let (mut words, mut cur, mut any) = (Vec::new(), String::new(), false);
    let mut chars = part.chars();
    let mut quote: Option<char> = None;
    while let Some(c) = chars.next() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some('"') | None, '\\') => {
                if let Some(n) = chars.next() {
                    cur.push(n);
                }
                any = true;
            }
            (Some(_), c) => cur.push(c),
            (None, '\'' | '"') => {
                quote = Some(c);
                any = true;
            }
            (None, c) if c.is_whitespace() => {
                if any || !cur.is_empty() {
                    words.push(std::mem::take(&mut cur));
                }
                any = false;
            }
            (None, c) => cur.push(c),
        }
    }
    if any || !cur.is_empty() {
        words.push(cur);
    }
    words
}

/// A program that runs the command given after its own options, with those of its options that
/// take the next word as their value, and how many plain words it takes before the command.
type Runner = (&'static str, &'static [&'static str], usize);

/// `env git …`, `nohup git …`, `xargs -n 1 git …`: what they run is the command that follows.
const RUNNERS: &[Runner] = &[
    ("env", &["-u", "--unset", "-C", "--chdir", "-S", "--split-string"], 0),
    ("command", &[], 0),
    ("builtin", &[], 0),
    ("exec", &["-a"], 0),
    ("time", &["-f", "--format", "-o", "--output"], 0),
    ("nice", &["-n", "--adjustment"], 0),
    ("nohup", &[], 0),
    ("stdbuf", &["-i", "-o", "-e"], 0),
    ("timeout", &["-s", "--signal", "-k", "--kill-after"], 1),
    (
        "xargs",
        &[
            "-n",
            "--max-args",
            "-L",
            "--max-lines",
            "-P",
            "--max-procs",
            "-I",
            "-d",
            "--delimiter",
            "-E",
            "-e",
            "-s",
            "--max-chars",
            "-a",
            "--arg-file",
        ],
        0,
    ),
];

/// The words of the command a part runs, past `VAR=value` assignments and the runners above with
/// their options: `GIT_DIR=.git nice -n 5 git gc` runs `git gc`. Quotes are removed.
fn command_words(part: &str) -> Vec<String> {
    let words = shell_words(part);
    let mut i = 0;
    loop {
        while words.get(i).is_some_and(|w| is_assignment(w)) {
            i += 1;
        }
        let Some(first) = words.get(i) else { return Vec::new() };
        let Some((_, with_value, plain)) = RUNNERS.iter().find(|(r, ..)| program(first) == *r) else { break };
        i += 1;
        let mut plain = *plain;
        while let Some(w) = words.get(i) {
            if w == "--" {
                i += 1;
                break;
            } else if with_value.contains(&w.as_str()) {
                i += 2;
            } else if (w.starts_with('-') && w.len() > 1) || is_assignment(w) {
                i += 1;
            } else if plain > 0 {
                plain -= 1;
                i += 1;
            } else {
                break;
            }
        }
    }
    words[i..].to_vec()
}

/// `NAME=value`, as set before a command or given to `env`.
fn is_assignment(w: &str) -> bool {
    w.split_once('=').is_some_and(|(name, _)| {
        !name.is_empty()
            && !name.starts_with(|c: char| c.is_ascii_digit())
            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    })
}

/// Options of `git` that come before the subcommand and take the next word as their value.
const GIT_GLOBAL_WITH_VALUE: &[&str] =
    &["-C", "-c", "--git-dir", "--work-tree", "--namespace", "--exec-path", "--config-env"];

/// The subcommand of a `git` command and its arguments, after git's global options (`-C <dir>`,
/// `-c k=v`, `--git-dir=…`, `--no-pager`…). `None` when `words` is no git command.
fn git_subcommand(words: &[String]) -> Option<(&str, Vec<&str>)> {
    let (first, rest) = words.split_first()?;
    if program(first) != "git" {
        return None;
    }
    let mut it = rest.iter().map(String::as_str);
    while let Some(w) = it.next() {
        if GIT_GLOBAL_WITH_VALUE.contains(&w) {
            it.next();
        } else if !w.starts_with('-') {
            return Some((w, it.collect()));
        }
    }
    None
}

/// A short option cluster (`-fu`) that holds `c`.
fn has_short(args: &[&str], c: char) -> bool {
    args.iter().any(|a| a.starts_with('-') && !a.starts_with("--") && a.contains(c))
}

/// A `git push` that overwrites the remote branch: `-f`, `--force`, `--force-with-lease`,
/// `--force-if-includes`, or a `+` refspec (`git push origin +main`).
pub fn force_pushes(part: &str) -> bool {
    let words = command_words(part);
    let Some(("push", args)) = git_subcommand(&words) else { return false };
    has_short(&args, 'f') || args.iter().any(|a| a.starts_with("--force") || a.starts_with('+'))
}

/// A git command that rewrites or discards history: `filter-repo`, `filter-branch`, `reflog expire`,
/// `gc --prune…`, `update-ref -d`, `branch -D` (or `--delete --force`), `reset --hard`, and a
/// forced push ([`force_pushes`]). `git branch -d`, which refuses an unmerged branch, and a plain
/// `git push` are not. The command is read past `VAR=value`, runners (`env`, `nice`, `xargs`…)
/// and quotes. For Auto mode and the TUI's labels.
pub fn rewrites_git_history(part: &str) -> bool {
    let words = command_words(part);
    let Some((sub, args)) = git_subcommand(&words) else { return false };
    let has = |f: &str| args.contains(&f);
    match sub {
        "filter-repo" | "filter-branch" => true,
        "reflog" => args.first() == Some(&"expire"),
        "gc" => args.iter().any(|a| a.starts_with("--prune")),
        "update-ref" => has("-d") || has("--delete"),
        "branch" => {
            let short = |c: char| has_short(&args, c);
            short('D') || (has("--delete") && (has("--force") || short('f'))) || (short('d') && short('f'))
        }
        "reset" => has("--hard"),
        "push" => force_pushes(part),
        _ => false,
    }
}

/// A git subcommand Auto asks before whatever its options, as [`RISKY`] does for `git push`
/// written plainly: `git -C repo push`, `env git clean -fd`.
fn risky_git(part: &str) -> bool {
    let words = command_words(part);
    git_subcommand(&words).is_some_and(|(sub, _)| matches!(sub, "push" | "clean"))
}

/// A `curl`/`wget` that only talks to this machine (`localhost`, `127.0.0.1`, `[::1]`), or a
/// `docker`/`kubectl` command that only looks: nothing is damaged and nothing leaves.
fn stays_local(p: &str, risky: &str) -> bool {
    let words = shell_words(p);
    let after = |prog: &str| -> Vec<String> {
        words.iter().skip_while(|w| program(w) != prog).skip(1).filter(|w| !w.starts_with('-')).cloned().collect()
    };
    match risky {
        "curl " | "wget " => {
            let local = |w: &str| {
                let host = w.split_once("://").map(|(_, r)| r).unwrap_or(w);
                let host = host.split('/').next().unwrap_or_default();
                let host = host.rsplit_once('@').map(|(_, h)| h).unwrap_or(host);
                let host = if host.starts_with('[') {
                    host.split(']').next().unwrap_or_default().trim_start_matches('[')
                } else {
                    host.split(':').next().unwrap_or_default()
                };
                matches!(host, "localhost" | "127.0.0.1" | "0.0.0.0" | "::1")
            };
            let urls: Vec<&String> = words.iter().filter(|w| w.contains("://")).collect();
            let bare_local = words.iter().any(|w| w.starts_with("localhost") || w.starts_with("127.0.0.1"));
            (!urls.is_empty() || bare_local) && urls.iter().all(|u| local(u))
        }
        "docker " => {
            let sub = after("docker");
            let sub: Vec<&str> = sub.iter().map(String::as_str).collect();
            matches!(
                sub.as_slice(),
                [
                    "ps" | "images"
                        | "logs"
                        | "inspect"
                        | "version"
                        | "info"
                        | "stats"
                        | "top"
                        | "port"
                        | "diff"
                        | "history",
                    ..
                ] | ["compose", "ps" | "logs" | "config" | "images" | "ls" | "top", ..]
                    | ["container" | "image" | "volume" | "network", "ls" | "inspect", ..]
            )
        }
        "kubectl " => matches!(
            after("kubectl").first().map(String::as_str),
            Some("get" | "describe" | "logs" | "top" | "version" | "explain" | "api-resources" | "cluster-info")
        ),
        _ => false,
    }
}

/// A command line that only reads the web: each part a `curl` or `wget` that prints what it
/// downloads (no file written, nothing uploaded or posted), or a filter reading its input
/// (`jq`, `head`, `grep`…). Plan runs it like any other read.
pub fn reads_the_web(command: &str) -> bool {
    let parts = split_compound(command);
    let mut fetches = false;
    for p in &parts {
        let words = shell_words(p.trim());
        let Some(first) = words.first() else { return false };
        // Output into a file is a write; into the null device or stderr, not.
        let quiet = |w: &str| matches!(w, "2>&1" | ">/dev/null" | "2>/dev/null" | "/dev/null");
        if words.iter().any(|w| w.contains('>') && !quiet(w))
            || words.windows(2).any(|w| w[0] == ">" && w[1] != "/dev/null")
        {
            return false;
        }
        let rest = &words[1..];
        match program(first).as_str() {
            "curl" => {
                let writes = rest.iter().enumerate().any(|(i, w)| {
                    let method = |m: &str| !matches!(m.to_ascii_uppercase().as_str(), "GET" | "HEAD");
                    matches!(
                        w.as_str(),
                        "-o" | "--output"
                            | "-O"
                            | "--remote-name"
                            | "--remote-name-all"
                            | "-T"
                            | "--upload-file"
                            | "-F"
                            | "--form"
                            | "-K"
                            | "--config"
                            | "--json"
                            | "-c"
                            | "--cookie-jar"
                            | "-D"
                            | "--dump-header"
                    ) || w.starts_with("-d")
                        || w.starts_with("--data")
                        || w.starts_with("--output=")
                        || w.starts_with("--form")
                        || (w.starts_with("-o") && w.len() > 2 && !w.starts_with("--"))
                        || (matches!(w.as_str(), "-X" | "--request") && rest.get(i + 1).is_some_and(|m| method(m)))
                        || w.strip_prefix("-X").filter(|m| !m.is_empty()).is_some_and(method)
                        || w.strip_prefix("--request=").is_some_and(method)
                });
                if writes {
                    return false;
                }
                fetches = true;
            }
            "wget" => {
                let to_stdout =
                    rest.windows(2).any(|w| matches!(w[0].as_str(), "-O" | "--output-document") && w[1] == "-")
                        || rest
                            .iter()
                            .any(|w| matches!(w.as_str(), "-O-" | "-qO-" | "-qO" | "--output-document=-" | "--spider"));
                let posts = rest.iter().any(|w| {
                    w.starts_with("--post")
                        || w.starts_with("--body")
                        || (w.starts_with("--method") && !w.ends_with("GET"))
                });
                if !to_stdout || posts {
                    return false;
                }
                fetches = true;
            }
            "jq" | "head" | "tail" | "grep" | "egrep" | "wc" | "sort" | "uniq" | "cut" | "tr" | "cat" => {
                if p.contains(" -i") || program(first) == "cat" && rest.iter().any(|w| !w.starts_with('-')) {
                    return false;
                }
            }
            _ => return false,
        }
    }
    fetches
}

fn part_allowed(p: &str, depth: u8) -> bool {
    if RISKY.iter().any(|r| has_word(p, r) && !stays_local(p, r)) || rewrites_git_history(p) || risky_git(p) {
        return false;
    }
    // The program run past assignments and runners: `nohup rm x`, `xargs rm < list`.
    if command_words(p).first().is_some_and(|w| REMOVERS.contains(&program(w).as_str())) {
        return false;
    }
    // `echo $(rm -rf src)` runs `rm`: what a substitution runs is checked as a command of its own.
    let inner = crate::rule::substitutions(p);
    if depth < 3 && !inner.iter().all(|i| split_compound(i).iter().all(|q| part_allowed(q.trim(), depth + 1))) {
        return false;
    }
    let words: Vec<&str> = p.split_whitespace().collect();
    let Some(first) = words.first() else { return true };
    let first = program(first);
    // `powershell -Command "Remove-Item x"`, `cmd /c del x`, `bash -c "rm x"`.
    if WRAPPERS.contains(&first.as_str()) && depth < 3 {
        let at = words.iter().position(|w| {
            let w = w.to_ascii_lowercase();
            matches!(w.as_str(), "-c" | "/c" | "/k" | "-command" | "-encodedcommand" | "-ec")
        });
        if let Some(i) = at {
            if matches!(words[i].to_ascii_lowercase().as_str(), "-encodedcommand" | "-ec") {
                return false; // what it runs can't be read: ask.
            }
            let inner = words[i + 1..].join(" ");
            let inner = inner.trim().trim_matches(['"', '\'']);
            return split_compound(inner).iter().all(|q| part_allowed(q.trim(), depth + 1));
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::{auto_mode_allows, rewrites_git_history, PermissionMode};

    #[test]
    fn auto_asks_before_git_history_rewrites() {
        for c in [
            "git filter-repo --path secret.txt --invert-paths",
            "git filter-branch --tree-filter 'rm x' HEAD",
            "git -C repo filter-branch --env-filter true",
            "git -c user.name=x filter-repo --force",
            "git --no-pager -C /srv/repo --git-dir=.git reflog expire --expire=now --all",
            "git reflog expire --expire=now --all && git gc --prune=now",
            "git gc --prune=now --aggressive",
            "git gc --prune",
            "git update-ref -d refs/heads/old",
            "git --git-dir=a.git update-ref --delete refs/original/x",
            "git branch -D feature",
            "git branch --delete --force feature",
            "git branch -df feature",
            "git branch -fd feature",
            "/usr/bin/git branch -D feature",
            // Behind assignments, runners and quotes.
            "env git filter-repo --path x --invert-paths",
            "env -u PAGER GIT_DIR=.git git filter-repo --force",
            "command git filter-branch HEAD",
            "time git reflog expire --expire=now --all",
            "nice -n 5 git gc --prune=now",
            "nohup git filter-branch --tree-filter true HEAD",
            "xargs -n 1 git branch -D < list",
            "timeout 60 git gc --prune=now",
            "GIT_DIR=.git git filter-branch --tree-filter true HEAD",
            "git 'filter-branch' HEAD",
            "git \"filter\"-repo --force",
            // Forced pushes and hard resets, behind git's own options too.
            "git -C repo push --force",
            "git --no-pager push -f",
            "git push origin +main",
            "git push --force-with-lease origin main",
            "git push -fu origin main",
            "git -C repo reset --hard",
            "git reset --hard HEAD~1",
        ] {
            assert!(rewrites_git_history(c), "{c} rewrites history");
            assert!(!auto_mode_allows(c), "{c} should ask in Auto");
        }
        for c in [
            "git branch -d merged",
            "git branch --delete merged",
            "git branch -a",
            "git -C repo branch --list",
            "git gc",
            "git gc --auto",
            "git reflog",
            "git reflog show",
            "git update-ref HEAD abc123",
            "git -c core.pager=cat log --oneline",
            "git commit -m 'filter-repo notes'",
            "echo git filter-branch",
            "git status",
            "env git status",
            "nice -n 5 git gc",
            "xargs -n 1 git branch -d < list",
            "git reset --soft HEAD~1",
            "git -C repo reset",
            "GIT_PAGER=cat git log -p",
        ] {
            assert!(!rewrites_git_history(c), "{c} is no rewrite");
            assert!(auto_mode_allows(c), "{c} should run in Auto");
        }
        // A plain push is still asked, as a risky command, but it rewrites nothing.
        for c in ["git push origin main", "git -C repo push", "env git push", "git push -u origin main"] {
            assert!(!rewrites_git_history(c), "{c} is no rewrite");
            assert!(!super::force_pushes(c), "{c} is no forced push");
            assert!(!auto_mode_allows(c), "{c} should ask in Auto");
        }
        for c in ["git push -f", "git -C r push origin +main", "env git push --force"] {
            assert!(super::force_pushes(c), "{c} forces");
        }
    }

    #[test]
    fn the_command_is_read_past_assignments_runners_and_quotes() {
        use super::command_words;
        let w = |c: &str| command_words(c).join(" ");
        assert_eq!(w("GIT_DIR=.git nice -n 5 git gc"), "git gc");
        assert_eq!(w("env -i A=1 -u B -- git log"), "git log");
        assert_eq!(w("time -f %e nohup xargs -I {} -n 1 git show {}"), "git show {}");
        assert_eq!(w("timeout -s KILL 30s make test"), "make test");
        assert_eq!(w("git 'filter-branch' 'a b'"), "git filter-branch a b");
        assert_eq!(w("echo \\$HOME"), "echo $HOME");
        assert_eq!(w("A=1"), "");
        assert_eq!(w("cargo test"), "cargo test");
        // What a runner starts is checked as a removal too.
        for c in ["nohup rm -r build", "find . -name '*.o' | xargs rm", "env FOO=1 shred x"] {
            assert!(!auto_mode_allows(c), "{c} should ask in Auto");
        }
        for c in ["nohup cargo build", "find . -name '*.o' | xargs ls -l", "FOO=1 cargo test"] {
            assert!(auto_mode_allows(c), "{c} should run in Auto");
        }
    }

    #[test]
    fn auto_asks_before_windows_removals_too() {
        for c in [
            "del /q build\\out.txt",
            "rd /s /q pages",
            "rmdir /s pages",
            "Remove-Item -Recurse pages",
            "remove-item pages",
            "ri pages",
            "Clear-Content notes.txt",
            "C:\\Windows\\System32\\cmd.exe /c del x",
            "cmd /c \"del x\"",
            "powershell -NoProfile -Command \"Remove-Item -Recurse pages\"",
            "pwsh.exe -c 'ri pages'",
            "powershell -EncodedCommand SQBFAFgA",
            "bash -c \"rm -r pages\"",
            "cd pages && rm -rf x",
            "dd if=/dev/zero of=x",
            "x=1; curl https://example.com",
            "git push origin main",
        ] {
            assert!(!auto_mode_allows(c), "{c} should ask in Auto");
        }
        for c in [
            "python build_deck.py",
            "powershell -NoProfile -ExecutionPolicy Bypass -File render.ps1",
            "powershell -Command \"Get-ChildItem pages\"",
            "cmd /c dir",
            "cargo build",
            "echo rd",
            // Risky words inside other words are not those commands.
            r#"python pptx_tool.py add deck.pptx --json '{"title": "Each has a job"}'"#,
            "grep --curly-braces x",
        ] {
            assert!(auto_mode_allows(c), "{c} should run in Auto");
        }
    }

    #[test]
    fn short_rules_distinguish_all_modes() {
        assert_eq!(PermissionMode::Default.short_rule(), "asks edits & shell");
        assert_eq!(PermissionMode::AcceptEdits.short_rule(), "auto-edits · asks shell");
        assert_eq!(PermissionMode::Auto.short_rule(), "asks before damage or sending out");
        assert_eq!(PermissionMode::Plan.short_rule(), "read-only");
        assert_eq!(PermissionMode::DontAsk.short_rule(), "denies unallowed");
        assert_eq!(PermissionMode::BypassPermissions.short_rule(), "no prompts");
    }
}
