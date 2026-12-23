//! Diagnostics after edits (GOALS pillar 3).
//!
//! A file the model just wrote that no longer parses is told with the edit's own result, instead
//! of several turns later when a check finally runs on it. This is the part that needs no
//! language server and no project setup: the language's own parser, run on the one file, when
//! it is installed. It says nothing about types or other files; the project's checks and
//! `PostToolUse` hooks do that.
//!
//! Nothing is added to a result when the file parses, when its language has no parser here, or
//! when the parser is missing or slow: a strong model on a healthy file never sees this. A file
//! is parsed as what it is, not only by its extension: a script by its `#!` line, and a template
//! (`{{ name }}`, `{% if %}`), a list of JSON lines, Flow or JSX in `.js` not at all.

use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

/// How long a parser may take on one file before its answer is dropped.
const TIMEOUT: Duration = Duration::from_secs(10);
/// A parser's first errors, not its whole output: the size of a message, whatever the model.
const MAX_LINES: usize = 12;
const MAX_CHARS: usize = 1_500;

/// Parses the file named as its argument and prints `file:line:col: SyntaxError: msg`.
const PYTHON: &str = "import ast,sys\np=sys.argv[1]\ntry:\n ast.parse(open(p,'rb').read(),p)\nexcept SyntaxError as e:\n print('%s:%s:%s: SyntaxError: %s'%(p,e.lineno,e.offset,e.msg));sys.exit(1)\nexcept (ValueError,OSError):\n pass\n";

/// What a file failed to parse with, and what the parser said.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Diagnostic {
    pub parser: &'static str,
    pub message: String,
    /// It didn't parse before the change either.
    pub already: bool,
}

impl Diagnostic {
    /// The text added to the edit's result.
    pub fn text(&self, file: &str) -> String {
        if self.already {
            return format!(
                "\n\n<system-reminder>\n{file} does not parse ({}), and it didn't before this change either:\n{}\n\
                 </system-reminder>",
                self.parser, self.message
            );
        }
        format!(
            "\n\n<system-reminder>\nAfter this change, {file} does not parse ({}):\n{}\nFix it before going \
             on, unless a later edit you already planned completes it.\n</system-reminder>",
            self.parser, self.message
        )
    }
}

type Parsers = &'static [(&'static str, &'static [&'static str])];

const SH: Parsers = &[("sh", &["-n"])];
const BASH: Parsers = &[("bash", &["-n"])];

/// The parsers tried for a file, by extension and, for scripts, their `#!` line: each a program
/// and the arguments before the path.
fn parsers(path: &Path, text: &str) -> Parsers {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or_default().to_ascii_lowercase();
    // `#!/usr/bin/env -S bash -e` runs bash: the first word that isn't env, a flag or a variable.
    let runs = text.lines().next().and_then(|l| l.strip_prefix("#!")).and_then(|l| {
        l.split_whitespace()
            .map(|w| w.rsplit('/').next().unwrap_or(w))
            .find(|w| *w != "env" && !w.starts_with('-') && !w.contains('='))
    });
    match ext.as_str() {
        "py" if runs.is_some_and(|r| r.starts_with("python2")) => &[],
        "py" => &[("python3", &["-c", PYTHON]), ("python", &["-c", PYTHON])],
        "js" | "mjs" | "cjs" if text.contains("@flow") => &[],
        "js" | "mjs" | "cjs" => &[("node", &["--check"])],
        "sh" | "bash" => match runs {
            Some("sh" | "dash" | "ash") => SH,
            Some("bash") => BASH,
            Some("zsh") => &[("zsh", &["-n"])],
            Some("ksh") => &[("ksh", &["-n"])],
            // fish, or a program that isn't a shell.
            Some(_) => &[],
            // Sourced or run by name: bash takes what sh does and more.
            None if ext == "sh" => &[("bash", &["-n"]), ("sh", &["-n"])],
            None => BASH,
        },
        "rb" => &[("ruby", &["-c"])],
        "php" => &[("php", &["-l"])],
        _ => &[],
    }
}

/// A template of the language, not the language: `{{ name }}`, `{{- if .x }}`, `{% for %}`. Asked
/// only of a file that doesn't parse. An f-string's `{{x}}` and JSX's `style={{a: 1}}` aren't one.
fn is_template(text: &str) -> bool {
    text.lines().any(|l| {
        let opens = |s: &str| {
            let word = s.trim_start_matches(['-', '~', ' ']);
            (s.starts_with([' ', '-', '~', '.', '#']) || s.starts_with("cookiecutter"))
                && word.starts_with(|c: char| c.is_alphabetic() || matches!(c, '.' | '$' | '#' | '"' | '_'))
        };
        (l.contains("{%") && l.contains("%}"))
            || l.match_indices("{{").any(|(i, _)| opens(&l[i + 2..]) && l[i..].contains("}}"))
    })
}

/// JSON is parsed here. Files written with comments (JSONC: editor and compiler settings) are
/// not strict JSON on purpose and are left alone, and so are an empty file and JSON lines.
fn check_json(text: &str) -> Option<String> {
    if text.contains("//") || text.contains("/*") || text.trim().is_empty() {
        return None;
    }
    let error = serde_json::from_str::<serde_json::Value>(text).err()?;
    let value = |l: &str| serde_json::from_str::<serde_json::Value>(l).is_ok_and(|v| v.is_object() || v.is_array());
    let mut lines = text.lines().filter(|l| !l.trim().is_empty()).peekable();
    if lines.clone().count() > 1 && lines.peek().is_some() && lines.all(value) {
        return None;
    }
    Some(error.to_string())
}

fn clip(output: &str) -> String {
    let mut out = String::new();
    for line in output.lines().map(str::trim_end).filter(|l| !l.is_empty()).take(MAX_LINES) {
        if out.len() + line.len() > MAX_CHARS {
            break;
        }
        out.push_str(line);
        out.push('\n');
    }
    out.trim_end().to_string()
}

/// Does `path`, as it is on disk now, parse? `None` when it does, or when nothing here can tell.
/// `before` is the file's text before the change, to say whether the change is what broke it.
pub(crate) async fn check(path: &Path, before: Option<&str>) -> Option<Diagnostic> {
    let text = String::from_utf8_lossy(&tokio::fs::read(path).await.ok()?).into_owned();
    let (parser, message) = parse(path, &text).await?;
    if is_template(&text) {
        return None;
    }
    let already = match before.filter(|b| !b.trim().is_empty()) {
        Some(before) => did_not_parse(path, before).await,
        None => false,
    };
    Some(Diagnostic { parser, message, already })
}

/// Did `text`, the file's earlier contents, fail to parse too? Checked in a copy elsewhere.
async fn did_not_parse(path: &Path, text: &str) -> bool {
    let (Ok(dir), Some(name)) = (tempfile::tempdir(), path.file_name()) else { return false };
    let copy = dir.path().join(name);
    std::fs::write(&copy, text).is_ok() && parse(&copy, text).await.is_some()
}

/// The parser that refuses `path` (holding `text`), and what it says.
async fn parse(path: &Path, text: &str) -> Option<(&'static str, String)> {
    if path.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("json")) {
        return check_json(text).map(|message| ("JSON", message));
    }
    for (program, args) in parsers(path, text) {
        let mut cmd = tokio::process::Command::new(program);
        cmd.args(*args).arg(path).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        cmd.kill_on_drop(true);
        if let Some(dir) = path.parent() {
            cmd.current_dir(dir);
        }
        // Not installed: try the next name, or say nothing.
        let Ok(child) = cmd.spawn() else { continue };
        let Ok(Ok(out)) = tokio::time::timeout(TIMEOUT, child.wait_with_output()).await else { return None };
        if out.status.success() {
            return None;
        }
        // Killed, or the program itself failed to start properly: not a verdict on the file.
        out.status.code()?;
        let said = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        // JSX in a .js file: the project's build reads it, node doesn't.
        if *program == "node" && said.contains("Unexpected token '<'") {
            return None;
        }
        let message = clip(&said);
        return (!message.is_empty()).then_some((*program, message));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_is_checked_and_jsonc_left_alone() {
        assert!(check_json(r#"{"a": 1}"#).is_none());
        assert!(check_json(r#"{"a": 1,}"#).unwrap().contains("line 1"));
        assert!(check_json("{\n  // editor settings\n  \"a\": 1,\n}").is_none());
    }

    #[test]
    fn only_known_languages_have_a_parser() {
        assert!(!parsers(Path::new("a.py"), "").is_empty());
        assert!(!parsers(Path::new("a.MJS"), "").is_empty());
        assert!(parsers(Path::new("a.rs"), "").is_empty(), "a build, not a parser: left to the checks");
        assert!(parsers(Path::new("a.ts"), "").is_empty());
        assert!(parsers(Path::new("Makefile"), "").is_empty());
    }

    #[test]
    fn long_output_is_clipped_to_its_first_errors() {
        let many = (0..100).map(|i| format!("a.py:{i}: error")).collect::<Vec<_>>().join("\n\n");
        assert_eq!(clip(&many).lines().count(), MAX_LINES);
        assert!(clip(&"x".repeat(5_000)).is_empty(), "one endless line says nothing useful");
    }

    #[tokio::test]
    async fn a_broken_file_is_reported_and_a_good_one_is_not() {
        let dir = tempfile::tempdir().unwrap();
        let bad = dir.path().join("bad.json");
        std::fs::write(&bad, "{\"a\": }").unwrap();
        let d = check(&bad, None).await.unwrap();
        assert_eq!(d.parser, "JSON");
        assert!(d.text("bad.json").contains("bad.json does not parse (JSON)"));
        let good = dir.path().join("good.json");
        std::fs::write(&good, "{\"a\": 1}").unwrap();
        assert_eq!(check(&good, None).await, None);
        // No parser for the language, or a file that isn't there: nothing is said.
        let rust = dir.path().join("a.rs");
        std::fs::write(&rust, "fn main( {").unwrap();
        assert_eq!(check(&rust, None).await, None);
        assert_eq!(check(&dir.path().join("missing.json"), None).await, None);
    }

    /// With the language's own parser, when this machine has it.
    #[tokio::test]
    async fn python_and_shell_syntax_errors_name_the_line() {
        let dir = tempfile::tempdir().unwrap();
        let has = |p: &str| std::process::Command::new(p).arg("--version").output().is_ok();
        if has("python3") || has("python") {
            let f = dir.path().join("m.py");
            std::fs::write(&f, "def f(:\n    pass\n").unwrap();
            let d = check(&f, None).await.unwrap();
            assert!(d.message.contains(":1:") && d.message.contains("SyntaxError"), "{}", d.message);
            std::fs::write(&f, "def f():\n    pass\n").unwrap();
            assert_eq!(check(&f, None).await, None);
            assert!(!dir.path().join("__pycache__").exists(), "the check leaves no file behind");
        }
        if has("sh") {
            let f = dir.path().join("s.sh");
            std::fs::write(&f, "if true; then\necho x\n").unwrap();
            assert!(check(&f, None).await.is_some());
            std::fs::write(&f, "if true; then\necho x\nfi\n").unwrap();
            assert_eq!(check(&f, None).await, None);
        }
    }

    #[test]
    fn a_script_is_parsed_by_what_its_first_line_runs() {
        let by = |name: &str, text: &str| parsers(Path::new(name), text).first().map(|p| p.0);
        assert_eq!(by("a.sh", "#!/bin/bash\n"), Some("bash"));
        assert_eq!(by("a.sh", "#!/usr/bin/env -S FOO=1 bash -e\n"), Some("bash"));
        assert_eq!(by("a.sh", "#!/bin/sh -e\n"), Some("sh"));
        assert_eq!(by("a.sh", "#!/usr/bin/env zsh\n"), Some("zsh"));
        assert_eq!(by("a.sh", "#!/usr/bin/env fish\n"), None);
        assert_eq!(by("a.sh", "arr=(1 2)\n"), Some("bash"));
        assert_eq!(by("a.py", "#!/usr/bin/python2.7\nprint 1\n"), None);
        assert_eq!(by("a.js", "/* @flow */\n"), None);
    }

    #[test]
    fn templates_and_json_lines_are_not_broken_files() {
        for t in ["image: {{ .Values.image }}", "{{- if x }}", "{% if a %}b{% endif %}", "x={{cookiecutter.name}}"] {
            assert!(is_template(t), "{t}");
        }
        for t in ["f\"{{x}}\"", "<a style={{color: 1}}>", "{\"a\": {\"b\": {}}}", "a = {{1, 2}: 3}"] {
            assert!(!is_template(t), "{t}");
        }
        assert!(check_json("{\"a\":1}\n{\"a\":2}\n").is_none());
        assert!(check_json("").is_none());
        assert!(check_json("{\"a\": 1,\n\"b\": }\n").is_some());
        assert!(check_json("1\n2\n").is_some(), "numbers on lines aren't records");
    }

    #[tokio::test]
    async fn a_file_broken_before_the_change_is_not_blamed_on_it() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("a.json");
        std::fs::write(&f, "{\"a\": , \"b\": 1}").unwrap();
        let d = check(&f, Some("{\"a\": }")).await.unwrap();
        assert!(d.already && !d.text("a.json").contains("After this change"), "{}", d.text("a.json"));
        let d = check(&f, Some("{\"a\": 1}")).await.unwrap();
        assert!(!d.already && d.text("a.json").contains("After this change, a.json does not parse"));
    }
}
