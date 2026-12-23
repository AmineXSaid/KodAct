//! The commands a shell line runs, as a deny or ask rule would spell them.
//!
//! A rule names a command the way people write it (`Bash(rm:*)`). The same command can be
//! written inside another (`sh -c 'rm x'`, `xargs rm`, `if …; then rm x; fi`) or spelled another
//! way (`/bin/rm`, `'rm'`, `git -C . push`). [`commands_run`] lists each command in the line's
//! own spelling and in the plain one. Only what the text shows is found: a name the shell
//! computes (`$CMD x`), a script file or another program's code (`python -c`) is not.

use crate::rule::substitutions;
use crate::shell::split_compound;

/// How deep commands inside commands are followed.
const MAX_DEPTH: usize = 32;
/// How many commands are listed, so a hostile line can't take long.
pub(crate) const MAX_COMMANDS: usize = 2_000;

/// Listed in place of what lies deeper than is followed. Auto asks, as for any program a
/// substitution names.
const TOO_DEEP: &str = "$(";

/// Every command `line` runs that its text shows, as written and in the plain spelling.
pub(crate) fn commands_run(line: &str) -> Vec<String> {
    let mut out = vec![];
    collect(line, 0, false, &mut out);
    out
}

/// [`commands_run`], a word that holds blanks kept in quotes in the plain spelling, for a reader
/// that judges by arguments: in `alembic revision -m 'downgrade base'` nothing is downgraded.
pub(crate) fn commands_quoted(line: &str) -> Vec<String> {
    let mut out = vec![];
    collect(line, 0, true, &mut out);
    out
}

fn collect(line: &str, depth: usize, quote: bool, out: &mut Vec<String>) {
    if depth > MAX_DEPTH {
        out.push(TOO_DEEP.to_string());
        return;
    }
    for part in split_compound(line) {
        if out.len() >= MAX_COMMANDS {
            return;
        }
        out.push(part.clone());
        for inner in substitutions(&part) {
            collect(&inner, depth + 1, quote, out);
        }
        match unwrapped(&part) {
            Some(inner) => collect(inner, depth + 1, quote, out),
            None => simple(&part, depth, quote, out),
        }
    }
}

/// What shell syntax around a command leaves of it: `then rm x`, `{ rm x`, `( rm x )`,
/// `f() { rm x`, `case a in b) rm x`. `None` when the part starts with the command itself.
pub(crate) fn unwrapped(part: &str) -> Option<&str> {
    let part = part.trim();
    if let Some(rest) = part.strip_prefix('(') {
        let rest = rest.trim_end();
        return Some(rest.strip_suffix(')').unwrap_or(rest));
    }
    let first = part.split_whitespace().next()?;
    let rest = part[first.len()..].trim_start();
    match first {
        "if" | "then" | "elif" | "else" | "while" | "until" | "do" | "!" | "{" | "coproc" => return Some(rest),
        // `case x in pattern) command`
        "case" => return part.split_once(" in ").map(|(_, arm)| arm),
        "function" => return part.split_once('{').map(|(_, body)| body),
        _ => {}
    }
    // `name() { …` and a later arm of a case, `pattern) …`: the text up to an unquoted `)`.
    let close = part.find(')')?;
    let head = &part[..close];
    if head.contains(['\'', '"', '`', '$', '\\']) {
        return None;
    }
    (!head.contains('(') || head.ends_with('(')).then(|| &part[close + 1..])
}

/// A simple command's plain spelling, and the commands it runs in turn.
fn simple(part: &str, depth: usize, quote: bool, out: &mut Vec<String>) {
    // A heredoc is what the command reads, not its arguments.
    let words = shell_words(crate::damage::without_heredoc(part));
    let mut i = 0;
    // Assignments and launchers that run the rest as a command, with their options.
    let name = loop {
        let Some(w) = words.get(i) else { return };
        if is_assignment(w) {
            i += 1;
            continue;
        }
        let name = w.rsplit('/').next().unwrap_or(w);
        let takes_value: &[&str] = match name {
            "env" => &["-u", "-C", "-S", "--unset", "--chdir"],
            "sudo" | "doas" => &["-u", "-g", "-h", "-p", "-C", "-D", "-r", "-t", "-U", "--user", "--group"],
            "nice" => &["-n", "--adjustment"],
            "ionice" => &["-c", "-n", "-p"],
            "timeout" => &["-s", "-k", "--signal", "--kill-after"],
            "stdbuf" => &["-i", "-o", "-e"],
            "xargs" => &["-I", "-n", "-P", "-L", "-d", "-a", "-s", "-E", "--max-args", "--max-procs", "--delimiter"],
            "command" | "builtin" | "exec" | "nohup" | "time" | "setsid" => &[],
            _ => break name,
        };
        // `command -v rm` asks where `rm` is; it doesn't run it.
        if name == "command" && words.get(i + 1).is_some_and(|o| o == "-v" || o == "-V") {
            break name;
        }
        i += 1;
        while let Some(o) = words.get(i).filter(|o| o.starts_with('-')) {
            i += if takes_value.contains(&o.as_str()) { 2 } else { 1 };
        }
        // `timeout 30 cmd`: its duration.
        if name == "timeout" && words.get(i).is_some_and(|d| d.starts_with(|c: char| c.is_ascii_digit())) {
            i += 1;
        }
    };
    let mut rest = &words[i + 1..];
    match name {
        // git's own options before its subcommand: `git -C dir -c k=v --no-pager push`.
        "git" => {
            while let Some(o) = rest.first().filter(|o| o.starts_with('-')) {
                let value =
                    matches!(o.as_str(), "-C" | "-c" | "--git-dir" | "--work-tree" | "--namespace" | "--config-env");
                rest = &rest[if value { 2 } else { 1 }.min(rest.len())..];
            }
        }
        "eval" => collect(&rest.join(" "), depth + 1, quote, out),
        "sh" | "bash" | "zsh" | "dash" | "ksh" | "ash" => {
            // `bash -lc 'command'`; without -c, a heredoc is the script.
            let is_c = |o: &String| o.starts_with('-') && !o.starts_with("--") && o.ends_with('c');
            if let Some(at) = rest.iter().position(is_c) {
                if let Some(script) = rest[at + 1..].iter().find(|w| !w.starts_with('-')) {
                    collect(script, depth + 1, quote, out);
                }
            } else if let Some((_, body)) = part.split_once('\n').filter(|(l, _)| l.contains("<<")) {
                collect(body, depth + 1, quote, out);
            }
        }
        "find" => {
            for (at, _) in
                rest.iter().enumerate().filter(|(_, w)| matches!(w.as_str(), "-exec" | "-execdir" | "-ok" | "-okdir"))
            {
                let run: Vec<String> =
                    rest[at + 1..].iter().take_while(|w| *w != ";" && *w != "+").map(|w| quoted(w)).collect();
                collect(&run.join(" "), depth + 1, quote, out);
            }
        }
        _ => {}
    }
    let mut plain = name.to_string();
    for w in rest {
        plain.push(' ');
        if quote && w.contains(char::is_whitespace) {
            plain.push_str(&quoted(w));
        } else {
            plain.push_str(w);
        }
    }
    if plain != part.trim() {
        out.push(plain);
    }
}

/// `NAME=value` before a command.
fn is_assignment(w: &str) -> bool {
    w.split_once('=').is_some_and(|(n, _)| {
        !n.is_empty()
            && !n.starts_with(|c: char| c.is_ascii_digit())
            && n.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    })
}

/// A word written so the shell reads it back as one word.
fn quoted(w: &str) -> String {
    if !w.is_empty() && w.chars().all(|c| c.is_alphanumeric() || "-_./=:,+@%{}*".contains(c)) {
        w.to_string()
    } else {
        format!("'{}'", w.replace('\'', "'\\''"))
    }
}

/// The words of a simple command as the program gets them: split at blanks outside quotes, the
/// quotes and backslashes removed.
fn shell_words(part: &str) -> Vec<String> {
    let (mut out, mut cur, mut started) = (vec![], String::new(), false);
    let (mut single, mut double) = (false, false);
    let all: Vec<char> = part.chars().collect();
    let mut chars = crate::scan::Cursor::new(&all);
    while let Some(c) = chars.next() {
        // `$(a "b c")` is part of one word.
        if c == '$' && !single {
            if let Some(group) = chars.group() {
                cur.push(c);
                cur.extend(group);
                started = true;
                continue;
            }
        }
        match c {
            '\'' if !double => (single, started) = (!single, true),
            '"' if !single => (double, started) = (!double, true),
            '\\' if !single => match chars.next() {
                Some('\n') | None => {}
                Some(n) => {
                    // Inside double quotes a backslash only escapes these.
                    if double && !matches!(n, '$' | '`' | '"' | '\\') {
                        cur.push('\\');
                    }
                    cur.push(n);
                    started = true;
                }
            },
            c if c.is_whitespace() && !single && !double => {
                if started {
                    out.push(std::mem::take(&mut cur));
                    started = false;
                }
            }
            c => {
                cur.push(c);
                started = true;
            }
        }
    }
    if started {
        out.push(cur);
    }
    out
}
