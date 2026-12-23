//! The words of a command line that may name a file, for judging where a command reaches.
//!
//! A `/` is also a division, a separator, a pattern and prose. A word given to a program as an
//! argument of its own is taken as it is written; text inside a quoted argument (a script, a
//! query, a message) names a file only when it is written like one that can be there.

use crate::damage::code_writes_to;
use crate::mode::{assigned, command_words, git_subcommand, program, shell_words};
use crate::rule::{arithmetic, substitutions, without_substitutions};
use crate::shell::{fill, split_with_separators, Separator};
use crate::spelling::unwrapped;

const MAX_DEPTH: usize = 8;
const SHELLS: &[&str] = &["sh", "bash", "zsh", "dash", "ksh", "ash"];
const AWKS: &[&str] = &["awk", "gawk", "mawk", "nawk"];
const GREPS: &[&str] = &["grep", "egrep", "fgrep", "rg", "ag", "ack"];
const JQS: &[&str] = &["jq", "gojq", "yq"];
/// Programs whose arguments are never files: numbers, sets of characters, questions.
const NO_FILES: &[&str] = &["test", "[", "[[", "tr", "let"];
/// Programs that store, print or compute what they are given on standard input.
const DATA: &[&str] = &["cat", "tee", "git", "gh", "glab", "bc", "dc", "wc", "base64", "read", "sed"];

pub(crate) fn path_words(command: &str) -> Vec<String> {
    let mut out = vec![];
    gather(command, 0, &mut out);
    out
}

fn gather(command: &str, depth: usize, out: &mut Vec<String>) {
    if depth > MAX_DEPTH {
        // Too deep to follow: every word counts.
        out.extend(command.split_whitespace().map(str::to_string));
        return;
    }
    let parts = split_with_separators(command);
    // `D=/etc; cp x $D/y`: what the command itself sets is filled in like the environment.
    let own = assigned(&parts.iter().map(|(p, _)| p.clone()).collect::<Vec<_>>());
    for (part, sep) in &parts {
        let part = fill(part, &own);
        for inner in substitutions(&part) {
            gather(&inner, depth + 1, out);
        }
        // `((n / 2))` works a number out.
        if part.strip_prefix('(').and_then(|p| p.strip_suffix(')')).is_some_and(|p| arithmetic(p).is_some()) {
            continue;
        }
        match unwrapped(&part) {
            Some(inner) => gather(inner, depth + 1, out),
            None => of_command(&part, *sep == Separator::Pipe, depth, out),
        }
    }
}

/// The words of one simple command; `piped`: another reads what it prints.
fn of_command(part: &str, piped: bool, depth: usize, out: &mut Vec<String>) {
    // `python3 -c "open('/srv/x', 'w')"`: a file one-line code writes.
    out.extend(code_writes_to(part));
    let outer = without_substitutions(part);
    let (line, body) = match outer.split_once('\n') {
        Some((line, body)) if line.contains("<<") => (line, Some(body)),
        _ => (outer.as_str(), None),
    };
    let words = shell_words(line);
    let command = command_words(line);
    let start = words.len() - command.len();
    let name = command.first().map(|w| program(w)).unwrap_or_default();
    let name = name.as_str();
    let shell = SHELLS.contains(&name);
    let interpreter = crate::damage::is_interpreter(name);
    let text = text_arguments(name, &command);
    let operator = |w: &str| {
        let w = w.trim_start_matches(|c: char| c.is_ascii_digit());
        !w.is_empty() && w.chars().all(|c| "<>&|".contains(c)) && w.contains(['<', '>'])
    };
    for (i, w) in words.iter().enumerate() {
        let before = i.checked_sub(1).map(|b| words[b].as_str()).unwrap_or_default();
        let redirects = w.trim_start_matches(|c: char| c.is_ascii_digit() || c == '&').starts_with(['<', '>']);
        if redirects || operator(before) {
            out.push(w.clone());
            continue;
        }
        // The program itself: running one is not reaching into its folder.
        if i == 0 || i == start {
            continue;
        }
        let delimits = ["-d", "-F", "-t", "--delimiter", "--field-separator"].contains(&before)
            && (["cut", "sort", "paste", "column", "join"].contains(&name)
                || AWKS.contains(&name)
                || words[..start].iter().any(|r| program(r) == "xargs"));
        if delimits {
            continue;
        }
        if i < start {
            out.push(w.clone());
            continue;
        }
        let blank = w.contains(char::is_whitespace);
        match name {
            _ if NO_FILES.contains(&name) => {}
            "for" if line.contains("((") => {}
            "expr" if w == "/" => {}
            "echo" | "printf" if blank || w == "/" => {
                // `echo "$list" | xargs touch`: another program takes the words.
                if piped {
                    out.extend(pieces(w, true));
                }
            }
            _ => match text.get(i - start) {
                Some(Text::Message) => {}
                Some(Text::Code) => out.extend(pieces(w, false)),
                Some(Text::Commands) => gather(w, depth + 1, out),
                _ => {
                    out.push(w.clone());
                    if blank {
                        out.extend(pieces(w, true));
                    }
                }
            },
        }
    }
    if name == "eval" {
        gather(&command[1..].join(" "), depth + 1, out);
    }
    if let Some(body) = body {
        if shell {
            gather(body, depth + 1, out);
        } else if piped || !(interpreter || DATA.contains(&name) || AWKS.contains(&name) || JQS.contains(&name)) {
            out.extend(pieces(body, true));
        }
    }
}

/// The words in a text that are written like files that can be there: `/etc/x` where `/etc` is a
/// folder, not `/` or `/2`. `home`: `~/x` counts too (in awk, `~` compares).
fn pieces(text: &str, home: bool) -> Vec<String> {
    let there = |p: &str| match p.strip_prefix('/') {
        Some(rest) => {
            let top = rest.split('/').next().unwrap_or_default();
            !top.is_empty() && std::path::Path::new("/").join(top).exists()
        }
        None => p != ".." && (home || !p.starts_with('~')) && p != "~",
    };
    text.split_whitespace()
        .map(|p| p.trim_start_matches(|c: char| c.is_ascii_digit() || "<>&|'\"(;".contains(c)))
        .map(|p| p.split(['"', '\'']).next().unwrap_or_default().trim_end_matches([';', ')', ',', '.']))
        .filter(|p| !p.is_empty() && there(p))
        .map(str::to_string)
        .collect()
}

#[derive(Clone, Copy, PartialEq)]
enum Text {
    /// An argument like any other.
    No,
    /// A script, a pattern or a query.
    Code,
    /// Prose, recorded as it is.
    Message,
    /// A command line.
    Commands,
}

/// Which of a command's words (its program first) are text and not a file's name.
fn text_arguments(name: &str, words: &[String]) -> Vec<Text> {
    let mut out = vec![Text::No; words.len()];
    let short = |w: &str| w.starts_with('-') && !w.starts_with("--") && w.len() > 1;
    let ends = |w: &str, of: &str| short(w) && w.ends_with(|c| of.contains(c));
    let mark = |out: &mut Vec<Text>, i: usize, t: Text| {
        if let Some(o) = out.get_mut(i) {
            *o = t;
        }
    };
    if let Some((sub, _)) = git_subcommand(words) {
        if matches!(sub, "commit" | "tag" | "notes" | "stash" | "merge") {
            for (i, w) in words.iter().enumerate().skip(1) {
                if w == "--message" || ends(w, "m") {
                    mark(&mut out, i + 1, Text::Message);
                } else if w.starts_with("--message=") || (short(w) && w.contains('m')) {
                    out[i] = Text::Message; // `-m"text"`, `-am"text"`
                }
            }
        }
        return out;
    }
    if matches!(name, "gh" | "glab") {
        for (i, w) in words.iter().enumerate().skip(1) {
            if ["-b", "-t", "-n", "--body", "--title", "--notes", "--message", "--description"].contains(&w.as_str()) {
                mark(&mut out, i + 1, Text::Message);
            } else if ["--body=", "--title=", "--notes="].iter().any(|o| w.starts_with(o)) {
                out[i] = Text::Message;
            }
        }
        return out;
    }
    if SHELLS.contains(&name) {
        if let Some(c) = words.iter().position(|w| ends(w, "c")) {
            if let Some(n) = words[c + 1..].iter().position(|w| !w.starts_with('-')) {
                out[c + 1 + n] = Text::Commands;
            }
        }
        return out;
    }
    if crate::damage::is_interpreter(name) {
        let flags = if name.starts_with("python") {
            "c"
        } else if name == "php" {
            "r"
        } else {
            "eEp"
        };
        for (i, w) in words.iter().enumerate().skip(1) {
            if ends(w, flags) || matches!(w.as_str(), "--eval" | "--print" | "eval") {
                mark(&mut out, i + 1, Text::Code);
            }
        }
        return out;
    }
    // The script is the first plain argument, unless an option gives it (`-e`) or names its file.
    let (script, file, one, two): (&str, &str, &[&str], &[&str]) = if AWKS.contains(&name) {
        ("", "f", &["-F", "-v", "--assign"], &[])
    } else if matches!(name, "sed" | "gsed") {
        ("e", "f", &["-l"], &[])
    } else if GREPS.contains(&name) {
        let one = &["-m", "-A", "-B", "-C", "-g", "-t", "-T", "-d", "-D", "--glob", "--type", "--iglob"];
        ("e", "f", one, &[])
    } else if JQS.contains(&name) {
        ("", "f", &["--indent", "-L"], &["--arg", "--argjson", "--slurpfile", "--rawfile"])
    } else {
        return out;
    };
    let (mut i, mut given) = (1, false);
    let mut first = None;
    while let Some(w) = words.get(i) {
        if (!script.is_empty() && ends(w, script)) || matches!(w.as_str(), "--expression" | "--regexp") {
            mark(&mut out, i + 1, Text::Code);
            (given, i) = (true, i + 1);
        } else if ends(w, file) || matches!(w.as_str(), "--file" | "--from-file") {
            (given, i) = (true, i + 1);
        } else if one.contains(&w.as_str()) {
            i += 1;
        } else if two.contains(&w.as_str()) {
            i += 2;
        } else if first.is_none() && !w.is_empty() && !w.starts_with('-') {
            first = Some(i);
        }
        i += 1;
    }
    if let Some(i) = first.filter(|_| !given) {
        out[i] = Text::Code;
    }
    out
}
