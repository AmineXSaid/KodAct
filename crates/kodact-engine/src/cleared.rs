//! A file removed so a check would be honest, and back on disk when the work is handed over
//! (GOALS pillar 3: verification).
//!
//! `rm -f out/stamp && ./watch.sh` says, in the model's own words, that `out/stamp` must be
//! absent for `./watch.sh` to measure anything: the command that follows the `rm` never names
//! the file, so the file is that run's own leavings, not its output. When the file is there
//! again at the end, the next run of that check — a person's, a grader's, CI's — starts from a
//! state the checked run did not. The harness says the file is there and leaves the rest to the
//! model: removing it may be right, keeping it may be right.
//!
//! What is left alone, so a wrong reading costs nothing: a path the following command does name
//! (`rm -f out.json && ./gen --out out.json` asked for that file), a `rm` with nothing after it
//! (plain cleanup), a glob or a variable (what came back cannot be known), and a path that no
//! longer exists.

use std::path::{Path, PathBuf};

/// A path a command cleared before running something that never names it.
#[derive(Debug, Clone, PartialEq)]
pub struct Cleared {
    /// The path as the command wrote it.
    pub path: String,
    /// What ran after the `rm`, as the command wrote it.
    pub then: String,
}

/// The paths `command` clears before running something else that doesn't name them.
pub fn cleared(command: &str) -> Vec<Cleared> {
    let mut out: Vec<Cleared> = vec![];
    let parts = segments(command);
    for (i, seg) in parts.iter().enumerate() {
        let Some(paths) = removed(seg) else { continue };
        let then = parts[i + 1..].iter().map(|s| s.trim()).collect::<Vec<_>>().join("; ");
        if then.trim().is_empty() {
            continue;
        }
        for path in paths {
            // The command after the `rm` names it: the file is what that command was asked to
            // make, not state it was asked to be rid of.
            if names(&then, &path) {
                continue;
            }
            if !out.iter().any(|c| c.path == path) {
                out.push(Cleared { path, then: then.clone() });
            }
        }
    }
    out
}

/// A command's steps, in order: `&&`, `||`, `;`, `|` and newlines all put one after another.
/// Quotes are honoured, so a separator inside one does not split a step.
fn segments(command: &str) -> Vec<String> {
    let mut out = vec![];
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut chars = command.chars().peekable();
    while let Some(c) = chars.next() {
        match quote {
            Some(q) => {
                if c == q {
                    quote = None;
                }
                cur.push(c);
            }
            None if c == '"' || c == '\'' => {
                quote = Some(c);
                cur.push(c);
            }
            None if matches!(c, ';' | '\n' | '|' | '&') => {
                // `&&` and `||` are one separator, not two.
                if chars.peek() == Some(&c) {
                    chars.next();
                }
                out.push(std::mem::take(&mut cur));
            }
            None => cur.push(c),
        }
    }
    out.push(cur);
    out.into_iter().filter(|s| !s.trim().is_empty()).collect()
}

/// A step's words, quotes honoured and taken off, so `rm 'a b.log'` is one path.
fn words(seg: &str) -> Vec<String> {
    let mut out = vec![];
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut started = false;
    for c in seg.chars() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => cur.push(c),
            None if c == '"' || c == '\'' => {
                quote = Some(c);
                started = true;
            }
            None if c.is_whitespace() => {
                if started {
                    out.push(std::mem::take(&mut cur));
                    started = false;
                }
            }
            None => {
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

/// The paths `seg` removes, if it is an `rm` of plain paths; None if it is not an `rm`.
fn removed(seg: &str) -> Option<Vec<String>> {
    let words = words(seg);
    let mut rest = words.iter();
    let mut first = rest.next()?.as_str();
    if first == "sudo" || first == "command" {
        first = rest.next()?;
    }
    if Path::new(first).file_name()? != "rm" {
        return None;
    }
    let mut paths = vec![];
    for w in rest {
        if w == "--" || w.starts_with('-') {
            continue;
        }
        // A glob, a variable or a substitution: what is on disk now says nothing about what the
        // command removed.
        if w.is_empty() || w.contains(['*', '?', '$', '`', '{', '~']) {
            return Some(vec![]);
        }
        paths.push(w.clone());
    }
    Some(paths)
}

/// `then` mentions `path`, as written or by its last component.
fn names(then: &str, path: &str) -> bool {
    if then.contains(path) {
        return true;
    }
    Path::new(path).file_name().and_then(|n| n.to_str()).is_some_and(|n| then.contains(n))
}

/// Those of `cleared` that are on disk now, with their paths as a person would read them.
/// A relative path is taken against `dir`, the directory the session works in.
pub fn still_there(cleared: &[Cleared], dir: &Path) -> Vec<Cleared> {
    cleared
        .iter()
        .filter(|c| {
            let p = PathBuf::from(&c.path);
            let full = if p.is_absolute() { p } else { dir.join(p) };
            full.exists()
        })
        .cloned()
        .collect()
}

/// What to tell the model: the files, and what each was cleared for. Facts only — whether to
/// remove them is the model's call.
pub fn note(there: &[Cleared]) -> String {
    let mut s = String::from("<system-reminder>\n");
    for c in there.iter().take(3) {
        s.push_str(&format!(
            "{} is on disk. A command of yours removed it before running `{}`, which doesn't name it, so the \
             file is that run's own leavings.\n",
            c.path,
            one_line(&c.then)
        ));
    }
    s.push_str(
        "Whatever runs next — a person's check, a grader's, CI's — starts with it there, not as you found it.\n\
         </system-reminder>",
    );
    s
}

/// A command on one line, short enough to read in a reminder.
fn one_line(s: &str) -> String {
    let flat = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() > 60 {
        format!("{}…", flat.chars().take(59).collect::<String>())
    } else {
        flat
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_cleared_for_a_check_is_told_apart_from_a_file_asked_for() {
        // The case this exists for: the file the next run must not find.
        let c = cleared("rm -f /tmp/frame.bmp && timeout 30 node vm.js");
        assert_eq!(c.len(), 1, "{c:?}");
        assert_eq!(c[0].path, "/tmp/frame.bmp");
        assert_eq!(c[0].then, "timeout 30 node vm.js");

        // The following command names it: it is that command's output, and wanted.
        assert!(cleared("rm -f out.json && ./gen --out out.json").is_empty());
        assert!(cleared("rm -rf dist; npm run build -- --outDir dist").is_empty());
        // Named by its last component alone.
        assert!(cleared("rm -f build/app.wasm && make build/app.wasm").is_empty());

        // Cleanup with nothing after it is cleanup.
        assert!(cleared("rm -f /tmp/frame.bmp").is_empty());
        assert!(cleared("cd /app && rm -rf node_modules").is_empty());

        // What cannot be read is left alone.
        assert!(cleared("rm -rf build/* && make").is_empty());
        assert!(cleared("rm -f \"$OUT\" && make").is_empty());
        assert!(cleared("make clean && make").is_empty());
        assert!(cleared("git rm -f old.c && make").is_empty(), "git rm is not rm");

        // Several steps, several files, and quoting.
        let c = cleared("rm -f 'a b.log' state.db; sleep 1; ./serve --port 8080");
        assert_eq!(c.iter().map(|c| c.path.as_str()).collect::<Vec<_>>(), ["a b.log", "state.db"]);
    }

    #[test]
    fn only_a_file_that_came_back_is_named() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("state.db"), "x").unwrap();
        let c = cleared("rm -f state.db gone.db && ./serve");
        let there = still_there(&c, d.path());
        assert_eq!(there.len(), 1, "{there:?}");
        assert_eq!(there[0].path, "state.db");

        let note = note(&there);
        assert!(note.contains("state.db is on disk"), "{note}");
        assert!(note.contains("`./serve`"), "{note}");
        assert!(!note.contains("gone.db"), "{note}");
        // A fact, not an instruction: what to do with it is the model's call.
        assert!(!note.to_lowercase().contains("you should") && !note.contains("Remove it"), "{note}");
    }
}
