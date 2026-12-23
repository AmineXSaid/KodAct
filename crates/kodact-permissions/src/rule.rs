use std::fmt;
use std::path::{Path, PathBuf};

use globset::GlobBuilder;

use crate::paths::normalize;
use crate::scan::{group_end_or_guess, heredoc_at, heredoc_end, Heredoc};
use crate::shell::split_compound;
use crate::spelling::commands_run;
use crate::{MatchMode, Request, Subject, EDIT_TOOLS, READ_TOOLS};

#[derive(Debug, thiserror::Error, PartialEq)]
#[error("invalid permission rule {rule:?}: {why}")]
pub struct RuleError {
    pub rule: String,
    pub why: String,
}

/// The part inside the parentheses of `Tool(spec)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuleSpec {
    /// `Tool` alone: every call.
    Any,
    /// Bash `git commit *` / legacy `git commit:*`: the command or anything after it.
    Prefix(String),
    /// Bash spec with a `*` elsewhere: shell-style wildcard over the command.
    Wildcard(String),
    /// Bash spec without wildcards: the exact command.
    Exact(String),
    /// Read / Edit family: a gitignore-style path pattern.
    Path(String),
    /// WebFetch `domain:example.com` (subdomains included).
    Domain(String),
    /// Any other tool: compared with the call's [`Subject::Name`] or command.
    Literal(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rule {
    pub tool: String,
    pub spec: RuleSpec,
    raw_spec: Option<String>,
}

impl fmt::Display for Rule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.raw_spec {
            Some(s) => write!(f, "{}({s})", self.tool),
            None => write!(f, "{}", self.tool),
        }
    }
}

fn is_bash(tool: &str) -> bool {
    tool == "Bash" || tool == "PowerShell"
}

impl Rule {
    pub fn parse(raw: &str) -> Result<Rule, RuleError> {
        let raw = raw.trim();
        let err = |why: &str| RuleError { rule: raw.to_string(), why: why.to_string() };
        let (tool, spec) = match raw.find('(') {
            Some(open) => {
                if !raw.ends_with(')') {
                    return Err(err("missing closing parenthesis"));
                }
                (&raw[..open], Some(raw[open + 1..raw.len() - 1].trim()))
            }
            None => (raw, None),
        };
        let tool = tool.trim();
        if tool.is_empty() || !tool.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '*' | '.')) {
            return Err(err("tool name must be letters, digits, '_', '-' or '*'"));
        }
        let spec_kind = match spec {
            None | Some("") | Some("*") => RuleSpec::Any,
            Some(s) if is_bash(tool) => {
                if let Some(p) = s.strip_suffix(":*") {
                    RuleSpec::Prefix(p.trim().to_string())
                } else if let Some(p) = s.strip_suffix(" *") {
                    if p.contains('*') {
                        RuleSpec::Wildcard(s.to_string())
                    } else {
                        RuleSpec::Prefix(p.trim().to_string())
                    }
                } else if s.contains('*') {
                    RuleSpec::Wildcard(s.to_string())
                } else {
                    RuleSpec::Exact(s.to_string())
                }
            }
            Some(s) if tool == "WebFetch" => match s.strip_prefix("domain:") {
                Some(d) if !d.is_empty() => RuleSpec::Domain(d.to_ascii_lowercase()),
                _ => return Err(err("WebFetch rules take domain:<host>")),
            },
            Some(s) if READ_TOOLS.contains(&tool) || EDIT_TOOLS.contains(&tool) => {
                // `[user-id]` is no set of letters, and a folder's name.
                let named = literal_glob(s).is_some_and(|l| GlobBuilder::new(&l).build().is_ok());
                GlobBuilder::new(s).build().map(|_| ()).or_else(|e| {
                    if named {
                        Ok(())
                    } else {
                        Err(err(&e.to_string()))
                    }
                })?;
                RuleSpec::Path(s.to_string())
            }
            Some(s) => RuleSpec::Literal(s.to_string()),
        };
        Ok(Rule {
            tool: tool.to_string(),
            raw_spec: match spec_kind {
                RuleSpec::Any => None,
                _ => spec.map(str::to_string),
            },
            spec: spec_kind,
        })
    }

    /// Does the rule's tool part cover `tool`?
    pub fn covers_tool(&self, tool: &str) -> bool {
        let t = self.tool.as_str();
        if t == tool || t == "*" {
            return true;
        }
        if t == "Edit" && EDIT_TOOLS.contains(&tool) {
            return true;
        }
        if t == "Read" && READ_TOOLS.contains(&tool) {
            return true;
        }
        // mcp__server and mcp__server__* cover every tool of that server.
        if let Some(server) = t.strip_suffix("__*").or(Some(t)).filter(|s| s.starts_with("mcp__")) {
            if server.matches("__").count() == 1 && tool.starts_with(&format!("{server}__")) {
                return true;
            }
        }
        false
    }

    pub fn matches(&self, req: &Request, cwd: &Path, mode: MatchMode) -> bool {
        if !self.covers_tool(req.tool) {
            return false;
        }
        match (&self.spec, &req.subject) {
            (RuleSpec::Any, _) => true,
            (RuleSpec::Prefix(_) | RuleSpec::Wildcard(_) | RuleSpec::Exact(_), Subject::Command(cmd)) => {
                let parts = split_compound(cmd);
                if parts.is_empty() {
                    return false;
                }
                match mode {
                    // An allow covers a command only if what runs is what the rule spells: a
                    // substitution in its arguments (`npm test $(touch x)`) runs another
                    // command first, which the rule never named.
                    MatchMode::All => parts.iter().all(|p| {
                        self.command_matches(p)
                            && (substitutions(p).iter().all(|s| only_text(s))
                                || matches!(self.spec, RuleSpec::Exact(_)))
                    }),
                    // A deny sees every command the line runs, however it is wrapped or spelled:
                    // `echo $(rm -rf x)`, `sh -c 'rm x'` and `git -C . push`.
                    MatchMode::Any => commands_run(cmd).iter().any(|c| self.command_matches(c)),
                }
            }
            (RuleSpec::Path(pattern), Subject::Path { path, .. }) => path_matches(pattern, path, cwd),
            (RuleSpec::Domain(d), Subject::Url(u)) => {
                host_of(u).map(|h| h == *d || h.ends_with(&format!(".{d}"))).unwrap_or(false)
            }
            (RuleSpec::Literal(l), Subject::Name(n)) => l == n,
            (RuleSpec::Literal(l), Subject::Command(c)) => l == c,
            _ => false,
        }
    }

    fn command_matches(&self, part: &str) -> bool {
        let part = part.trim();
        match &self.spec {
            RuleSpec::Prefix(p) => part == p || part.starts_with(&format!("{p} ")),
            RuleSpec::Exact(e) => part == e,
            RuleSpec::Wildcard(w) => wildcard(w, part),
            _ => false,
        }
    }
}

/// The sum in `$((sum))`, given what is between the outer parentheses. Two subshells
/// (`$((a); (b))`) and anything with a quote, a `;` or a line break of its own are commands.
pub(crate) fn arithmetic(inside: &str) -> Option<&str> {
    let sum = inside.strip_prefix('(')?.strip_suffix(')')?;
    let own = substitutions(sum).iter().fold(sum.to_string(), |s, n| s.replace(&format!("$({n})"), "0"));
    let mut depth = 0;
    let whole = own.chars().all(|c| {
        depth += i32::from(c == '(') - i32::from(c == ')');
        depth >= 0 && !matches!(c, ';' | '\n' | '"' | '\'' | '`' | '\\')
    });
    (whole && depth == 0).then_some(sum)
}

/// `cat <<'EOF' …`: a substitution that only gives back the text written in it, the way a
/// message of several lines is passed (`git commit -m "$(cat <<'EOF' …)"`). It runs nothing a
/// rule would need to name.
fn only_text(inner: &str) -> bool {
    let Some((line, _)) = inner.split_once('\n') else { return false };
    let line = line.trim();
    let chars: Vec<char> = line.chars().collect();
    let opened = line.find("<<").filter(|at| line[..*at].trim() == "cat").and_then(|at| heredoc_at(&chars, at));
    opened.is_some_and(|d| d.next == chars.len()) && split_compound(inner).len() == 1 && substitutions(inner).is_empty()
}

/// The commands a simple command runs inside substitutions, before it runs: `$(...)`, backticks,
/// and `<(...)` / `>(...)`. Single quotes keep them as text; double quotes don't. A heredoc's
/// text is read as the shell does: not at all when its delimiter is quoted.
pub(crate) fn substitutions(part: &str) -> Vec<String> {
    let chars: Vec<char> = part.chars().collect();
    let mut out = vec![];
    for (from, to, sum) in groups(&chars) {
        let inside: String = chars[from..to].iter().collect();
        // `$((n - 1))` works a number out: only what it substitutes in turn runs.
        match arithmetic(&inside).filter(|_| sum) {
            Some(sum) => out.extend(substitutions(sum)),
            None => out.push(inside),
        }
    }
    out.into_iter().map(|s: String| s.trim().to_string()).filter(|s| !s.is_empty()).collect()
}

/// The command without the text of its substitutions: `echo $(date) x` is `echo $() x`.
pub(crate) fn without_substitutions(part: &str) -> String {
    let chars: Vec<char> = part.chars().collect();
    let (mut out, mut at) = (String::new(), 0);
    for (from, to, _) in groups(&chars) {
        out.extend(&chars[at..from]);
        at = to;
    }
    out.extend(&chars[at..]);
    out
}

/// Where the text of each outermost substitution starts and ends, and whether it may be a sum
/// (`$((…))`).
fn groups(chars: &[char]) -> Vec<(usize, usize, bool)> {
    let (mut out, mut i, mut single, mut double) = (vec![], 0, false, false);
    let mut docs: Vec<Heredoc> = vec![];
    // The end of a heredoc's text being read: quotes are plain characters in it.
    let mut text_to = 0;
    while i < chars.len() {
        let c = chars[i];
        let in_text = i < text_to;
        match c {
            '\\' if !single => i += 1,
            '\'' if !double && !in_text => single = !single,
            '"' if !single && !in_text => double = !double,
            '`' if !single => {
                let start = i + 1;
                let mut j = start;
                while j < chars.len() && chars[j] != '`' {
                    j += if chars[j] == '\\' { 2 } else { 1 };
                }
                let end = j.min(chars.len());
                out.push((start.min(end), end, false));
                i = j;
            }
            '$' | '<' | '>' if !single && chars.get(i + 1) == Some(&'(') && (c == '$' || (!double && !in_text)) => {
                let end = group_end_or_guess(chars, i + 2);
                out.push((i + 2, end, c == '$' && end < chars.len()));
                i = end;
            }
            '<' if !single && !double && !in_text && chars.get(i + 1) == Some(&'<') => match heredoc_at(chars, i) {
                Some(d) => {
                    i = d.next - 1;
                    docs.push(d);
                }
                None => i += 2,
            },
            '\n' if !single && !double && !in_text && !docs.is_empty() => {
                let d = docs.remove(0);
                match heredoc_end(chars, i + 1, &d) {
                    // The next one's text starts at this one's end line.
                    Some(end) if d.quoted => {
                        i = end;
                        continue;
                    }
                    Some(end) => text_to = end,
                    None => docs.clear(),
                }
            }
            _ => {}
        }
        i += 1;
    }
    out
}

/// Shell-style `*` wildcard (matches any run of characters, including none).
fn wildcard(pattern: &str, text: &str) -> bool {
    let parts: Vec<&str> = pattern.split('*').collect();
    if parts.len() == 1 {
        return pattern == text;
    }
    let mut rest = text;
    if !rest.starts_with(parts[0]) {
        return false;
    }
    rest = &rest[parts[0].len()..];
    for (i, p) in parts.iter().enumerate().skip(1) {
        if i == parts.len() - 1 {
            return rest.ends_with(p);
        }
        match rest.find(p) {
            Some(pos) => rest = &rest[pos + p.len()..],
            None => return false,
        }
    }
    true
}

/// A glob read with its brackets as part of a name: `app/[slug]/*` for the folder `[slug]`, as
/// Next.js and SvelteKit name theirs, and `{x}` with no comma, which a shell leaves alone too.
/// `None` when the pattern has neither. Whoever matches tries this reading beside the glob's own.
pub fn literal_glob(pattern: &str) -> Option<String> {
    let (mut out, mut rest) = (String::new(), pattern);
    while let Some(c) = rest.chars().next() {
        let group = rest.strip_prefix('{').and_then(|r| r.split_once('}')).map(|(g, _)| g);
        match (c, group) {
            ('{', Some(g)) if !g.contains([',', '{']) => {
                out.push_str("[{]");
                out.push_str(&literal_glob(g).unwrap_or_else(|| g.to_string()));
                out.push_str("[}]");
                rest = &rest[g.len() + 2..];
                continue;
            }
            ('[' | ']', _) => out.extend(['[', c, ']']),
            _ => out.push(c),
        }
        rest = &rest[c.len_utf8()..];
    }
    (out != pattern).then_some(out)
}

/// Resolve a rule's path pattern: `//abs`, `~/home`, otherwise relative to cwd.
fn resolve_pattern(pattern: &str, cwd: &Path) -> String {
    if let Some(rest) = pattern.strip_prefix("//") {
        format!("/{rest}")
    } else if let Some(rest) = pattern.strip_prefix("~/") {
        dirs::home_dir().unwrap_or_default().join(rest).to_string_lossy().into_owned()
    } else if let Some(rest) = pattern.strip_prefix('/') {
        cwd.join(rest).to_string_lossy().into_owned()
    } else {
        let rest = pattern.strip_prefix("./").unwrap_or(pattern);
        if rest.contains('/') || rest.starts_with("**") {
            cwd.join(rest).to_string_lossy().into_owned()
        } else {
            // A bare name like `*.env` matches at any depth, gitignore-style.
            cwd.join("**").join(rest).to_string_lossy().into_owned()
        }
    }
}

fn path_matches(pattern: &str, path: &Path, cwd: &Path) -> bool {
    path_matches_on(cfg!(windows), pattern, path, cwd)
}

/// On Windows the filesystem ignores case and accepts both separators, so a
/// rule must too (a deny on `./secrets/**` also covers `.\Secrets\key`).
fn path_matches_on(windows: bool, pattern: &str, path: &Path, cwd: &Path) -> bool {
    let target: PathBuf = normalize(path, cwd);
    let resolved = resolve_pattern(pattern, cwd);
    let (target, resolved) = if windows {
        (PathBuf::from(crate::paths::fold(&target)), crate::paths::fold(Path::new(&resolved)))
    } else {
        (target, resolved)
    };
    let has_glob = resolved.contains(['*', '?', '[', '{']);
    if !has_glob {
        let p = PathBuf::from(&resolved);
        return target == p || target.starts_with(&p);
    }
    let matches = |p: &str| {
        let glob = GlobBuilder::new(p).literal_separator(true).backslash_escape(!windows).build();
        glob.is_ok_and(|g| g.compile_matcher().is_match(&target))
    };
    // A directory pattern (`src/**`) also matches the directory itself.
    matches(&resolved)
        || literal_glob(&resolved).is_some_and(|l| matches(&l))
        || resolved.strip_suffix("/**").map(|d| target == Path::new(d)).unwrap_or(false)
}

/// Lower-case host of an http(s) URL.
pub fn host_of(url: &str) -> Option<String> {
    let rest = url.split_once("://").map(|(_, r)| r).unwrap_or(url);
    let host_port = rest.split(['/', '?', '#']).next()?;
    let host = host_port.rsplit_once('@').map(|(_, h)| h).unwrap_or(host_port);
    let host = host.split(':').next()?;
    (!host.is_empty()).then(|| host.to_ascii_lowercase())
}

#[cfg(all(test, windows))]
mod windows_tests {
    use super::*;

    #[test]
    fn windows_rules_ignore_case_and_take_git_bash_paths() {
        let cwd = Path::new(r"C:\Users\me\proj");
        assert!(path_matches("./secrets/**", Path::new(r".\Secrets\key.pem"), cwd));
        assert!(path_matches("./secrets/**", Path::new(r"C:\USERS\me\proj\secrets\key.pem"), cwd));
        assert!(path_matches("./secrets/**", Path::new("/c/Users/me/proj/secrets/key.pem"), cwd));
        assert!(path_matches("*.env", Path::new(r"src\Prod.ENV"), cwd));
        assert!(!path_matches("./secrets/**", Path::new(r".\public\key.pem"), cwd));
    }
}
