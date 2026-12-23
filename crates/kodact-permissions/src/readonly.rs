//! Which shell commands only read. Manual runs these unasked and Plan runs nothing else, so a
//! command is one of them only when its arguments say so too: `sort` reads, `sort -o f` writes;
//! `git branch` lists, `git branch -D x` deletes. What isn't recognised is asked about.

use crate::mode::{program, shell_words};
use crate::shell::{split_compound, without_quiet_redirects};

/// Commands that only read, whatever their arguments.
const READERS: &[&str] = &[
    "ls", "cat", "head", "tail", "wc", "pwd", "echo", "grep", "egrep", "fgrep", "which", "stat", "du", "df", "whoami",
    "uname", "printenv", "cut", "diff", "basename", "dirname", "realpath", "readlink", "true", "false", "type", "jq",
];

/// Is every part of the command line known to be read-only?
pub fn command_is_read_only(command: &str) -> bool {
    let parts = split_compound(command);
    !parts.is_empty()
        && parts.iter().all(|p| {
            // A redirect to a file writes, and a substitution runs a command of its own.
            !(p.contains("$(") || p.contains('`') || p.contains("<("))
                && without_quiet_redirects(p).is_some_and(|p| only_reads(&p))
        })
}

/// Does this simple command only read? Redirects and substitutions are the caller's to check.
fn only_reads(part: &str) -> bool {
    let words = shell_words(part);
    let Some(first) = words.first() else { return false };
    if READERS.contains(&first.as_str()) {
        return true;
    }
    // The rest depend on their arguments, so those must be what they look like.
    if rewrites_words(part) {
        return false;
    }
    let args: Vec<&str> = words[1..].iter().map(String::as_str).collect();
    let none = |bad: &dyn Fn(&str) -> bool| !args.iter().any(|a| bad(a));
    match first.as_str() {
        "git" => git_only_reads(&args),
        // `env X=1 cmd` runs cmd.
        "env" => args.is_empty(),
        "find" => none(&|a| ["-exec", "-ok", "-delete", "-fprint", "-fls"].iter().any(|b| a.starts_with(b))),
        // `--compress-program` runs a program. Long options may be cut short (`--out`).
        "sort" => none(&|a| short(a, "o") || a.starts_with("--o") || a.starts_with("--co")),
        "uniq" => uniq_only_reads(&args),
        "date" => date_only_reads(&args),
        "tree" => none(&|a| short(a, "oR")),
        "file" => none(&|a| short(a, "C") || a.starts_with("--c")),
        "less" | "more" => none(&|a| {
            a.starts_with('+') || short(a, "oOk") || ["--log", "--LOG", "--lesskey"].iter().any(|b| a.starts_with(b))
        }),
        "rg" => none(&|a| a == "--pre" || a.starts_with("--pre=") || a.starts_with("--hostname-bin")),
        "sed" => {
            args.iter().any(|a| *a == "--quiet" || *a == "--silent" || short(a, "n"))
                && sed_scripts(&args, false).is_some_and(|s| s.iter().all(|s| sed_script_is_safe(s, false)))
        }
        _ => false,
    }
}

/// `-xyz` holding one of `chars`.
fn short(arg: &str, chars: &str) -> bool {
    arg.starts_with('-') && !arg.starts_with("--") && arg.contains(|c| chars.contains(c))
}

/// Does the shell turn words into others we can't see here: `{-o,x}`, `${x:--delete}`, `$'\x2d'`?
pub(crate) fn rewrites_words(part: &str) -> bool {
    let chars: Vec<char> = part.chars().collect();
    let (mut single, mut double, mut i) = (false, false, 0);
    while i < chars.len() {
        let rest = |s: &str| chars[i..].iter().copied().take(s.len()).eq(s.chars());
        match chars[i] {
            '\\' if !single => i += 1,
            '\'' if !double => single = !single,
            '"' if !single => double = !double,
            '$' if !single && (rest("${") || (!double && (rest("$'") || rest("$\"")))) => return true,
            '{' if !single && !double => {
                let inside: String = chars[i + 1..].iter().take_while(|c| **c != '}').collect();
                if inside.contains(',') || inside.contains("..") {
                    return true;
                }
            }
            _ => {}
        }
        i += 1;
    }
    false
}

/// `uniq [IN [OUT]]`: a second name is a file it writes.
fn uniq_only_reads(args: &[&str]) -> bool {
    let (mut files, mut value, mut plain) = (0, false, false);
    for a in args {
        if value {
            value = false;
        } else if !plain && *a == "--" {
            plain = true;
        } else if !plain && a.starts_with('-') && a.len() > 1 {
            value = matches!(*a, "-f" | "-s" | "-w" | "--skip-fields" | "--skip-chars" | "--check-chars");
        } else {
            files += 1;
        }
    }
    files <= 1
}

/// `date -s` and `date 01020304` set the clock.
fn date_only_reads(args: &[&str]) -> bool {
    let mut value = false;
    args.iter().all(|a| {
        if std::mem::take(&mut value) {
            return true;
        }
        value = matches!(*a, "-d" | "--date" | "-r" | "--reference" | "-f" | "--file");
        a.starts_with('+')
            || a.starts_with("-I")
            || a.starts_with("-d")
            || (a.starts_with('-') && !short(a, "s") && !a.starts_with("--s"))
    })
}

/// A `git` command, `args` after the word `git`, that only reads.
pub fn git_only_reads(args: &[&str]) -> bool {
    let Some((sub, args)) = args.split_first() else { return false };
    // `--output` writes a file, `--ext-diff` runs a program; git takes both cut short.
    if args.iter().any(|a| a.starts_with("--ou") || a.starts_with("--ext")) {
        return false;
    }
    // Lists only: each option is known, and a name is a pattern to list by, not a thing to make.
    let lists = |flags: &[&str], listing: &[&str]| {
        let name = |a: &str| a.split('=').next().unwrap_or(a).to_string();
        let is_listing = |a: &str| listing.contains(&name(a).as_str());
        let listed = args.iter().any(|a| is_listing(a));
        args.iter()
            .all(|a| if a.starts_with('-') { is_listing(a) || flags.contains(&name(a).as_str()) } else { listed })
    };
    match *sub {
        "status" | "diff" | "log" | "show" | "rev-parse" | "ls-files" | "blame" | "describe" => true,
        "for-each-ref" | "show-ref" | "rev-list" | "ls-tree" | "merge-base" | "name-rev" | "shortlog" | "cherry"
        | "diff-tree" | "diff-index" | "check-ignore" | "count-objects" => true,
        // Those options run the programs a repository's config names.
        "cat-file" => !args.iter().any(|a| a.starts_with("--f") || a.starts_with("--t")),
        // `-O` opens the files in a program.
        "grep" => !args.iter().any(|a| short(a, "O") || a.starts_with("--op")),
        "stash" => matches!(args.first(), Some(&"list" | &"show")),
        "worktree" => args.first() == Some(&"list"),
        // `git reflog expire` and `delete` forget commits.
        "reflog" => args.first().is_none_or(|a| *a == "show" || a.starts_with('-')),
        "branch" => lists(
            &[
                "-a",
                "-r",
                "-v",
                "-vv",
                "-i",
                "-q",
                "--all",
                "--remotes",
                "--verbose",
                "--show-current",
                "--sort",
                "--format",
                "--column",
                "--no-column",
                "--color",
                "--no-color",
                "--abbrev",
                "--no-abbrev",
                "--ignore-case",
                "--omit-empty",
            ],
            &["--list", "-l", "--contains", "--no-contains", "--merged", "--no-merged", "--points-at"],
        ),
        "tag" => {
            let numbered = |a: &str| a.strip_prefix("-n").is_some_and(|n| n.chars().all(|c| c.is_ascii_digit()));
            args.iter().any(|a| numbered(a)) && args.iter().all(|a| numbered(a) || !a.starts_with('-'))
                || lists(
                    &[
                        "-i",
                        "--sort",
                        "--format",
                        "--column",
                        "--no-column",
                        "--color",
                        "--ignore-case",
                        "--omit-empty",
                    ],
                    &["--list", "-l", "--contains", "--no-contains", "--merged", "--no-merged", "--points-at"],
                )
        }
        "remote" => match args.iter().find(|a| !matches!(**a, "-v" | "--verbose")) {
            None => true,
            Some(s) => matches!(*s, "show" | "get-url"),
        },
        "config" => args.first() == Some(&"--get") && !args[1..].iter().any(|a| a.starts_with('-')),
        _ => false,
    }
}

/// The scripts a `sed` command runs, with its other options known not to matter. `None` when an
/// option is not known, or reads the script from a file. `in_place`: `-i` is accepted.
fn sed_scripts(args: &[&str], in_place: bool) -> Option<Vec<String>> {
    const LONG: &[&str] = &[
        "--quiet",
        "--silent",
        "--regexp-extended",
        "--separate",
        "--null-data",
        "--unbuffered",
        "--posix",
        "--sandbox",
    ];
    let (mut scripts, mut names, mut it) = (vec![], vec![], args.iter());
    while let Some(a) = it.next() {
        if LONG.contains(a) || (in_place && (a.starts_with("--in-place"))) {
            continue;
        } else if let Some(s) = a.strip_prefix("--expression=") {
            scripts.push(s.to_string());
        } else if *a == "--expression" {
            scripts.push(it.next()?.to_string());
        } else if a.starts_with("--") {
            return None;
        } else if a.len() > 1 && a.starts_with('-') {
            let mut left = a[1..].chars();
            while let Some(c) = left.next() {
                match c {
                    'n' | 'E' | 'r' | 's' | 'u' | 'z' => {}
                    'e' => {
                        let here = left.as_str();
                        scripts.push(if here.is_empty() { it.next()?.to_string() } else { here.to_string() });
                        break;
                    }
                    // The rest of the word is the backup's suffix.
                    'i' if in_place => break,
                    _ => return None,
                }
            }
        } else {
            names.push(a.to_string());
        }
    }
    if scripts.is_empty() {
        scripts.push(names.first()?.clone());
    }
    Some(scripts)
}

/// A `sed` command that edits only the files it names: its script runs nothing (`e`) and writes
/// no other file (`w`). `words` are the command's, `sed` first.
pub(crate) fn sed_edits_only_its_files(part: &str) -> bool {
    let words = shell_words(part);
    let args: Vec<&str> = words.iter().skip(1).map(String::as_str).collect();
    !rewrites_words(part)
        && sed_scripts(&args, true).is_some_and(|s| s.iter().all(|script| sed_script_is_safe(script, true)))
}

/// Read a `sed` script command by command: false for one that runs a program (`e`), writes a file
/// (`w`), reads one (`r`), or isn't recognised. `text`: `a`, `i` and `c`, with their text, are fine.
fn sed_script_is_safe(script: &str, text: bool) -> bool {
    let c: Vec<char> = script.chars().collect();
    let mut i = 0;
    // To just after the next unescaped `delim`.
    let past = |mut i: usize, delim: char| -> Option<usize> {
        while i < c.len() {
            match c[i] {
                '\\' => i += 1,
                x if x == delim => return Some(i + 1),
                _ => {}
            }
            i += 1;
        }
        None
    };
    let digits = |mut i: usize| {
        while c.get(i).is_some_and(char::is_ascii_digit) {
            i += 1;
        }
        i
    };
    let blanks = |mut i: usize| {
        while c.get(i).is_some_and(|x| *x == ' ' || *x == '\t') {
            i += 1;
        }
        i
    };
    let address = |i: usize| -> Option<usize> {
        let end = match c.get(i) {
            Some('$') => i + 1,
            Some('0'..='9') => {
                let e = digits(i);
                if c.get(e) == Some(&'~') {
                    digits(e + 1)
                } else {
                    e
                }
            }
            Some('+' | '~') => digits(i + 1),
            Some('/') => past(i + 1, '/')?,
            Some('\\') => past(i + 2, *c.get(i + 1)?)?,
            _ => return Some(i),
        };
        let mut end = end;
        while matches!(c.get(i), Some('/' | '\\')) && matches!(c.get(end), Some('I' | 'M')) {
            end += 1;
        }
        Some(end)
    };
    while i < c.len() {
        if c[i].is_whitespace() || matches!(c[i], ';' | '{' | '}') {
            i += 1;
            continue;
        }
        let Some(mut at) = address(i) else { return false };
        at = blanks(at);
        if c.get(at) == Some(&',') {
            let Some(end) = address(blanks(at + 1)) else { return false };
            at = blanks(end);
        }
        while matches!(c.get(at), Some('!' | ' ')) {
            at += 1;
        }
        let Some(command) = c.get(at) else { return false };
        i = at + 1;
        match command {
            '{' | 'p' | '=' | 'd' | 'n' | 'N' | 'D' | 'P' | 'h' | 'H' | 'g' | 'G' | 'x' => {}
            'q' | 'Q' | 'l' => i = digits(blanks(i)),
            's' => {
                let Some(&delim) = c.get(i) else { return false };
                let Some(end) = past(i + 1, delim).and_then(|e| past(e, delim)) else { return false };
                i = end;
                while matches!(c.get(i), Some('g' | 'p' | 'i' | 'I' | 'm' | 'M' | '0'..='9')) {
                    i += 1;
                }
                // Another flag is `w` (writes a file) or `e` (runs the result).
                if c.get(i).is_some_and(|f| !f.is_whitespace() && !matches!(f, ';' | '}')) {
                    return false;
                }
            }
            // The text goes on to the end of the line, and past it after a backslash.
            'a' | 'i' | 'c' if text => {
                while i < c.len() && c[i] != '\n' {
                    i += if c[i] == '\\' { 2 } else { 1 };
                }
            }
            _ => return false,
        }
    }
    true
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
        if !crate::rule::substitutions(p).is_empty() || rewrites_words(p) {
            return false;
        }
        // Output into a file is a write; into the null device or stderr, not.
        let quiet = |w: &str| matches!(w, "2>&1" | ">/dev/null" | "2>/dev/null" | "/dev/null");
        if words.iter().any(|w| w.contains('>') && !quiet(w))
            || words.windows(2).any(|w| w[0] == ">" && w[1] != "/dev/null")
        {
            return false;
        }
        let to_null = |i: usize| words[i] == "/dev/null" && words[i - 1].ends_with('>');
        let rest: Vec<&str> =
            (1..words.len()).filter(|&i| !to_null(i) && !words[i].contains('>')).map(|i| words[i].as_str()).collect();
        match program(first).as_str() {
            "curl" if curl_prints(&rest) => fetches = true,
            "wget" if wget_prints(&rest) => fetches = true,
            "tr" => {}
            "cat" if rest.iter().all(|w| w.starts_with('-')) => {}
            "jq" | "head" | "tail" | "grep" | "egrep" | "wc" | "sort" | "uniq" | "cut" if only_reads(p) => {}
            _ => return false,
        }
    }
    fetches
}

/// Only http(s): `file:///home/me/.ssh/id_rsa` is a read of the disk.
fn web_url(word: &str) -> bool {
    word.split_once("://").is_none_or(|(scheme, _)| matches!(scheme.to_ascii_lowercase().as_str(), "http" | "https"))
}

/// Does `curl` with these arguments fetch and print, and nothing else? Its options that write a
/// file, send data or read a local file are many (`-o`, `--trace`, `--libcurl`, `-w %output{f}`,
/// `-H @f`), so only the known harmless ones pass.
fn curl_prints(args: &[&str]) -> bool {
    const FLAGS: &str = "sSLfkvIgiN#46";
    const VALUES: &str = "HAmewxXruo";
    const LONG_FLAGS: &[&str] = &[
        "silent",
        "show-error",
        "location",
        "fail",
        "fail-with-body",
        "head",
        "include",
        "insecure",
        "verbose",
        "compressed",
        "globoff",
        "no-buffer",
        "no-progress-meter",
        "progress-bar",
        "ipv4",
        "ipv6",
        "http1.1",
        "http2",
        "retry-connrefused",
        "retry-all-errors",
    ];
    const LONG_VALUES: &[&str] = &[
        "header",
        "user-agent",
        "max-time",
        "connect-timeout",
        "referer",
        "write-out",
        "request",
        "range",
        "user",
        "proxy",
        "noproxy",
        "retry",
        "retry-delay",
        "retry-max-time",
        "max-redirs",
        "url",
        "output",
    ];
    let fine = |name: &str, v: &str| match name {
        "X" | "request" => matches!(v.to_ascii_uppercase().as_str(), "GET" | "HEAD"),
        "w" | "write-out" => !v.starts_with('@') && !v.contains("%output"),
        "url" => web_url(v),
        // `-o /dev/null -w %{http_code}`: only the status is wanted.
        "o" | "output" => v == "/dev/null",
        _ => !v.starts_with('@'),
    };
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if let Some(long) = a.strip_prefix("--") {
            let (name, value) = long.split_once('=').map_or((long, None), |(n, v)| (n, Some(v)));
            if LONG_FLAGS.contains(&name) {
                continue;
            }
            let Some(v) = value.or_else(|| it.next().copied()) else { return false };
            if !LONG_VALUES.contains(&name) || !fine(name, v) {
                return false;
            }
        } else if let Some(cluster) = a.strip_prefix('-') {
            let mut left = cluster.chars();
            while let Some(c) = left.next() {
                if FLAGS.contains(c) {
                    continue;
                }
                let here = left.as_str();
                let Some(v) = (if here.is_empty() { it.next().copied() } else { Some(here) }) else { return false };
                if !VALUES.contains(c) || !fine(&c.to_string(), v) {
                    return false;
                }
                break;
            }
        } else if !web_url(a) {
            return false;
        }
    }
    true
}

/// Does `wget` with these arguments print what it fetches (`-O-`, `--spider`), and nothing else?
/// It also writes logs, cookies and archives and runs a password helper: only known options pass.
fn wget_prints(args: &[&str]) -> bool {
    let mut prints = false;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match *a {
            "-O-" | "-qO-" | "--output-document=-" | "--spider" => prints = true,
            "-O" | "-qO" | "--output-document" => match it.next() {
                Some(&"-") => prints = true,
                _ => return false,
            },
            "-q"
            | "--quiet"
            | "-S"
            | "--server-response"
            | "-nv"
            | "--no-verbose"
            | "-4"
            | "-6"
            | "--no-check-certificate" => {}
            "-T" | "-t" | "-U" | "--timeout" | "--tries" | "--user-agent" | "--header" => {
                if it.next().is_none() {
                    return false;
                }
            }
            w if ["--timeout=", "--tries=", "--user-agent=", "--header=", "--max-redirect="]
                .iter()
                .any(|p| w.starts_with(p)) => {}
            w if w.starts_with('-') || !web_url(w) => return false,
            _ => {}
        }
    }
    prints
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reading_command_reads_only_with_arguments_that_read() {
        for c in [
            "ls -la && git status",
            "grep -rn 'foo$' . | head",
            "find . -name '*.{a,b}' -type f",
            "find $HOME/x -name y",
            "sort -k2,2n -r f",
            "sort -t, -u f | uniq -c",
            "uniq -f 1 in",
            "date +%s",
            "date -d yesterday +%F",
            "date -Iseconds",
            "env | grep PATH",
            "less -R f",
            "rg --pretty x",
            "rg --pre-glob '*.gz' x",
            "tree -L 2",
            "sed -n 5p f",
            "sed -n '10,20p' f",
            "sed -n '/fn a/,/^}/p' f",
            "sed -nE 's/(a|b)/<\\1/gp' f",
            "sed -n -e '1p' -e '$p' f",
            "sed -n '/a/{=;p;}' f",
            "sed -n '5{p;q}' f",
            "git branch",
            "git branch -a -vv --sort=-committerdate",
            "git branch --list 'feat/*'",
            "git branch --merged main",
            "git branch --show-current",
            "git tag",
            "git tag -l 'v1.*'",
            "git tag -n3",
            "git remote -v",
            "git remote get-url origin",
            "git config --get user.name",
            "git log --oneline -5 --format=%h",
            "git show HEAD~{1}",
            "git for-each-ref --format='%(refname:short)' refs/heads/",
            "git rev-list --count main..HEAD",
            "git ls-tree -r --name-only HEAD",
            "git merge-base main HEAD",
            "git cat-file -p HEAD",
            "git grep -n 'a > b' -- src",
            "git stash list",
            "git stash show -p",
            "git worktree list --porcelain",
            "git reflog",
            "git reflog -5",
        ] {
            assert!(command_is_read_only(c), "{c} only reads");
        }
        for c in [
            "sort f -o g",
            "sort -uo g f",
            "sort --out=g f",
            "sort --compress-program=x f",
            "sort \"-\"o g f",
            "sort {-o,g} f",
            "sort $'-o' g f",
            "find . ${x:--delete}",
            "find . -ok rm {} ;",
            "find . -fls g",
            "find . \"-ex\"ec x",
            "uniq a b",
            "uniq -c a b",
            "date -s 2020-01-01",
            "date 01020304",
            "env touch x",
            "env A=1 touch x",
            "tree -o g",
            "file -C -m f",
            "less '+!touch x' f",
            "less -o g f",
            "rg --pre ./x y",
            "rg --pre=./x y",
            "cat <(touch x)",
            "sed -n 'w g' f",
            "sed -n '1e touch x' f",
            "sed -n '1 e touch x' f",
            "sed -n 's/a/b/w g' f",
            "sed -n 's/a/b/e' f",
            "sed -n '/a/,/b/w g' f",
            "sed -n '5{p;w g\n}' f",
            "sed -n -f s f",
            "sed -n --in-place p f",
            "sed -ni p f",
            "sed -n 1p -e 'w g' f",
            "git branch new",
            "git branch -D x",
            "git branch -m a b",
            "git branch -v -D x",
            "git branch {-D,x}",
            "git branch -u origin/x",
            "git tag v1",
            "git tag -d v1",
            "git tag -a v1 -m x",
            "git remote add o u",
            "git remote remove o",
            "git remote -v update",
            "git config --get a --unset",
            "git config user.name x",
            "git diff --output=g",
            "git diff --outp g",
            "git push",
            "git for-each-ref > refs.txt",
            "git cat-file --filters HEAD:a",
            "git cat-file --textconv HEAD:a",
            "git grep -Oless a",
            "git grep -nO a",
            "git grep --open-files-in-pager=x a",
            "git stash",
            "git stash drop",
            "git stash pop",
            "git worktree add ../x",
            "git worktree prune",
            "git reflog expire --all",
            "git reflog delete HEAD@{1}",
        ] {
            assert!(!command_is_read_only(c), "{c} may do more than read");
        }
    }

    #[test]
    fn web_reads_print_and_nothing_else() {
        for c in [
            "curl -sSL -H 'Accept: x' https://x.dev | jq .a",
            "curl -sSfL --max-time 10 https://x.dev",
            "curl -s -o /dev/null -w '%{http_code}' https://x.dev",
            "curl -X GET https://x.dev 2>&1 | sort | uniq -c",
            "wget -q -O - https://x.dev",
            "wget --spider https://x.dev",
        ] {
            assert!(reads_the_web(c), "{c} only reads");
        }
        for c in [
            "curl -sLo f https://x.dev",
            "curl -sO https://x.dev/f",
            "curl https://x.dev/$(cat f)",
            "curl https://x.dev/`cat f`",
            "curl --trace f https://x.dev",
            "curl --stderr f https://x.dev",
            "curl --libcurl f https://x.dev",
            "curl -sd a=1 https://x.dev",
            "curl -w '%output{f}x' https://x.dev",
            "curl -H @f https://x.dev",
            "curl file:///etc/x",
            "curl https://x.dev | sort -o f",
            "curl https://x.dev | uniq - f",
            "wget -qO- -o f https://x.dev",
            "wget -qO- --save-cookies f https://x.dev",
            "wget -qO- --use-askpass=./x https://x.dev",
        ] {
            assert!(!reads_the_web(c), "{c} may do more than read");
        }
    }

    #[test]
    fn a_sed_edit_runs_nothing_and_writes_only_its_files() {
        for c in [
            "sed -i 's/a/b/g' f",
            "sed -i.bak -e '3d' -e '/x/a new line' f",
            "sed --in-place 's|/a|/b|' f g",
            "sed -i '1i #!/bin/sh' f",
            "sed -i '/^$/d;s/  */ /' f",
        ] {
            assert!(sed_edits_only_its_files(c), "{c}");
        }
        for c in [
            "sed -i '1e touch x' f",
            "sed -i 's/a/touch x/e' f",
            "sed -i 'w .git/hooks/x' f",
            "sed -i 's/a/b/w g' f",
            "sed -i -f s f",
            "sed -i '/x/a text\n1e touch x' f",
        ] {
            assert!(!sed_edits_only_its_files(c), "{c}");
        }
    }
}
