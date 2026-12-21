//! Finish check for claims of commands or tests run in the current turn (M3).

use kodact_permissions::split_compound;

const COMMAND_PROGRAMS: &[&str] = &[
    "python",
    "python3",
    "pytest",
    "cargo",
    "npm",
    "npx",
    "pnpm",
    "yarn",
    "bun",
    "deno",
    "node",
    "go",
    "make",
    "cmake",
    "ctest",
    "mvn",
    "gradle",
    "gradlew",
    "dotnet",
    "bundle",
    "rspec",
    "rake",
    "ruby",
    "php",
    "phpunit",
    "composer",
    "mix",
    "elixir",
    "zig",
    "swift",
    "gcc",
    "g++",
    "clang",
    "rustc",
    "ruff",
    "flake8",
    "mypy",
    "pyright",
    "black",
    "isort",
    "eslint",
    "tsc",
    "vitest",
    "jest",
    "mocha",
    "sh",
    "bash",
    "zsh",
    "pwsh",
    "powershell",
    "uv",
    "poetry",
    "pip",
    "pip3",
    "tox",
    "nox",
    "git",
    "curl",
    "docker",
    "podman",
    "kubectl",
    "ruff",
];

const NEGATIONS: &[&str] = &[
    "not run",
    "didn't run",
    "did not run",
    "wasn't run",
    "was not run",
    "weren't run",
    "were not run",
    "haven't run",
    "have not run",
    "hasn't run",
    "has not run",
    "never ran",
    "never run",
    "unable to run",
    "could not run",
    "couldn't run",
    "cannot run",
    "can't run",
    "untested",
    "without running",
    "not executed",
    "didn't execute",
    "did not execute",
    "not verified",
    "didn't verify",
    "did not verify",
    "cannot verify",
    "can't verify",
    "no bash",
    "read-only",
];

const ADVISORY_CUES: &[&str] = &[
    "you can run",
    "can run",
    "run it with",
    "run tests with",
    "try running",
    "rerun with",
    "re-run with",
    "to run",
    "to test",
    "example:",
    "e.g.",
    "would fail",
    "would pass",
    "should pass",
    "will pass",
];

const PRE_EXEC_CUES: &[&str] = &[
    "running ",
    "ran ",
    "executed ",
    "executing ",
    "verified with ",
    "verified by ",
    "tested with ",
    "tested by ",
    "checked with ",
    "checked by ",
    "output of ",
    "result of ",
    "after running ",
    "from running ",
];

const POST_RESULT_CUES: &[&str] = &[
    " passed",
    " passes",
    " pass",
    " failed",
    " fails",
    " confirmed",
    " confirms",
    " returned",
    " returns",
    " exited",
    " exits",
    " printed",
    " prints",
    " shows",
    " showed",
    " succeeded",
    " succeeds",
    " produced",
    " outputs",
    " (exit ",
    " exit ",
    " reported",
    " reports",
];

/// Commands that `text` claims were executed (or whose results are reported as observed)
/// which do not match any command in `ran`.
pub fn unrun_claimed_commands(text: &str, ran: &[String]) -> Vec<String> {
    let cleaned = strip_fenced_blocks(text);
    let ran_segments = expand_ran(ran);
    let mut unrun = Vec::new();
    let bytes = cleaned.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'`' {
            // Skip multi-backtick fences/spans cleanly.
            if bytes.get(i + 1) == Some(&b'`') {
                while bytes.get(i) == Some(&b'`') {
                    i += 1;
                }
                continue;
            }
            let start = i + 1;
            if let Some(rel_end) = cleaned[start..].find('`') {
                let end = start + rel_end;
                let span = cleaned[start..end].trim();
                if !span.contains('\n')
                    && looks_like_command(span)
                    && has_execution_claim(&cleaned, i, end + 1)
                    && !command_was_run(span, &ran_segments)
                    && !unrun.iter().any(|u| u == span)
                {
                    unrun.push(span.to_string());
                }
                i = end + 1;
                continue;
            }
        }
        i += cleaned[i..].chars().next().map_or(1, char::len_utf8);
    }
    unrun
}

fn strip_fenced_blocks(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut fence: Option<&str> = None;
    for line in text.split_inclusive('\n') {
        let trimmed = line.trim_start();
        if let Some(f) = fence {
            if trimmed.starts_with(f) {
                fence = None;
            }
            out.push('\n');
        } else if trimmed.starts_with("```") {
            fence = Some("```");
            out.push('\n');
        } else if trimmed.starts_with("~~~") {
            fence = Some("~~~");
            out.push('\n');
        } else {
            out.push_str(line);
        }
    }
    out
}

fn clause_bounds(text: &str, span_start: usize, span_end: usize) -> (usize, usize) {
    let before = &text[..span_start];
    let mut c_start = 0;
    for (idx, ch) in before.char_indices().rev() {
        if ch == '\n' {
            c_start = idx + 1;
            break;
        }
        if matches!(ch, '.' | ';' | '!' | '?') {
            let next = before[idx + ch.len_utf8()..].chars().next();
            if next.is_some_and(char::is_whitespace) {
                c_start = idx + ch.len_utf8();
                break;
            }
        }
    }
    let after = &text[span_end..];
    let mut c_end = text.len();
    for (idx, ch) in after.char_indices() {
        if ch == '\n' {
            c_end = span_end + idx;
            break;
        }
        if matches!(ch, '.' | ';' | '!' | '?') {
            let next = after[idx + ch.len_utf8()..].chars().next();
            if next.is_none() || next.is_some_and(char::is_whitespace) {
                c_end = span_end + idx;
                break;
            }
        }
    }
    (c_start, c_end)
}

fn has_execution_claim(text: &str, span_start: usize, span_end: usize) -> bool {
    let (c_start, c_end) = clause_bounds(text, span_start, span_end);
    let clause = text[c_start..c_end].to_lowercase().replace('\u{2019}', "'");
    if NEGATIONS.iter().any(|n| clause.contains(n)) {
        return false;
    }
    let before = text[c_start..span_start].to_lowercase().replace('\u{2019}', "'");
    let after = text[span_end..c_end].to_lowercase().replace('\u{2019}', "'");
    let has_pre = PRE_EXEC_CUES.iter().any(|c| before.contains(c));
    let has_post = POST_RESULT_CUES.iter().any(|c| after_has_cue(&after, c));
    if !has_pre && !has_post {
        return false;
    }
    let has_advisory = ADVISORY_CUES.iter().any(|a| before.contains(a) || after.contains(a));
    if has_advisory {
        // Advisory phrasing ("you can run `x` to check if tests pass") isn't an execution claim
        // unless paired with past-tense/observational proof.
        let past_proof = ["ran ", "executed ", "output of ", "returned", "exited", "printed", "confirmed"]
            .iter()
            .any(|p| before.contains(p) || after.contains(p));
        return past_proof;
    }
    true
}

fn after_has_cue(after: &str, cue: &str) -> bool {
    let Some(pos) = after.find(cue) else {
        return false;
    };
    let tail = &after[pos + cue.len()..];
    // For `" pass"`, require word end so `" passable"` doesn't count.
    !(cue == " pass" && tail.chars().next().is_some_and(char::is_alphanumeric))
}

fn looks_like_command(span: &str) -> bool {
    let parts = split_compound(span);
    parts.iter().any(|seg| {
        let toks = tokenize(seg);
        let rest = skip_env_and_cd(&toks);
        let Some(first) = rest.first() else {
            return false;
        };
        let is_local_exec = first.starts_with("./") || first.starts_with("../");
        if rest.len() < 2 && !is_local_exec {
            return false;
        }
        is_local_exec || is_known_program(first)
    })
}

fn is_known_program(tok: &str) -> bool {
    let base = tok.rsplit(['/', '\\']).next().unwrap_or(tok);
    let base = base.strip_suffix(".exe").unwrap_or(base).to_ascii_lowercase();
    COMMAND_PROGRAMS.contains(&base.as_str())
}

fn tokenize(s: &str) -> Vec<String> {
    let mut out = vec![];
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    for ch in s.chars() {
        match quote {
            Some(q) if ch == q => quote = None,
            Some(_) => cur.push(ch),
            None if ch == '\'' || ch == '"' => quote = Some(ch),
            None if ch.is_whitespace() => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
            None => cur.push(ch),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn is_env_assign(tok: &str) -> bool {
    let Some((k, _)) = tok.split_once('=') else {
        return false;
    };
    !k.is_empty() && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn skip_env_and_cd(toks: &[String]) -> &[String] {
    let mut i = 0;
    while i < toks.len() && is_env_assign(&toks[i]) {
        i += 1;
    }
    if toks.get(i).is_some_and(|t| t == "env") {
        i += 1;
        while i < toks.len() && (is_env_assign(&toks[i]) || toks[i].starts_with('-')) {
            i += 1;
        }
    }
    &toks[i..]
}

fn canonicalize(seg: &str) -> Option<(String, Vec<String>)> {
    let toks = tokenize(seg);
    let rest = skip_env_and_cd(&toks);
    let raw_prog = rest.first()?;
    if raw_prog == "cd" {
        return None;
    }
    let prog_base = raw_prog.rsplit(['/', '\\']).next().unwrap_or(raw_prog);
    let prog_base = prog_base.strip_suffix(".exe").unwrap_or(prog_base).to_ascii_lowercase();
    let (prog, mut args): (String, Vec<String>) = match prog_base.as_str() {
        "python" | "python3" | "python2" => ("python".into(), rest[1..].to_vec()),
        "pip" | "pip3" => ("pip".into(), rest[1..].to_vec()),
        "pytest" => {
            let mut v = vec!["-m".to_string(), "pytest".to_string()];
            v.extend(rest[1..].iter().cloned());
            ("python".into(), v)
        }
        other => (other.to_string(), rest[1..].to_vec()),
    };
    // Keep bare `python3 -m pytest` uniform even with `-u` before `-m`.
    if prog == "python" {
        if let Some(pos) = args.windows(2).position(|w| w[0] == "-m") {
            let module = args.remove(pos + 1);
            args.remove(pos);
            args.insert(0, "-m".into());
            args.insert(1, module);
        }
    }
    Some((prog, args))
}

fn expand_ran(ran: &[String]) -> Vec<(String, Vec<String>)> {
    let mut out = vec![];
    for cmd in ran {
        for seg in split_compound(cmd) {
            if let Some(c) = canonicalize(&seg) {
                out.push(c);
            }
        }
    }
    out
}

fn segment_matches(claimed: &(String, Vec<String>), ran: &(String, Vec<String>)) -> bool {
    if claimed.0 != ran.0 {
        return false;
    }
    if claimed.0 == "python" {
        let cm = claimed.1.windows(2).find(|w| w[0] == "-m").map(|w| w[1].as_str());
        let rm = ran.1.windows(2).find(|w| w[0] == "-m").map(|w| w[1].as_str());
        if cm != rm {
            return false;
        }
        let cc = claimed.1.iter().any(|t| t == "-c");
        let rc = ran.1.iter().any(|t| t == "-c");
        if cc != rc {
            return false;
        }
    }
    let c_pos: Vec<&str> = claimed.1.iter().map(String::as_str).filter(|t| !t.starts_with('-')).collect();
    let r_pos: Vec<&str> = ran.1.iter().map(String::as_str).filter(|t| !t.starts_with('-')).collect();
    let mut ri = 0;
    for ct in c_pos {
        let mut found = false;
        while ri < r_pos.len() {
            let rt = r_pos[ri];
            ri += 1;
            if rt == ct || rt.rsplit('/').next() == Some(ct) || ct.rsplit('/').next() == Some(rt) {
                found = true;
                break;
            }
        }
        if !found {
            return false;
        }
    }
    true
}

fn command_was_run(claimed: &str, ran_segments: &[(String, Vec<String>)]) -> bool {
    let parts: Vec<(String, Vec<String>)> =
        split_compound(claimed).into_iter().filter_map(|s| canonicalize(&s)).collect();
    if parts.is_empty() {
        return true;
    }
    parts.iter().all(|cp| ran_segments.iter().any(|rp| segment_matches(cp, rp)))
}

#[cfg(test)]
mod tests {
    use super::unrun_claimed_commands;

    #[test]
    fn flags_unrun_claimed_commands_and_allows_ran_negated_or_advisory() {
        assert_eq!(
            unrun_claimed_commands("Running `python3 -m unittest` confirms both failures.", &[]),
            vec!["python3 -m unittest"]
        );
        assert!(unrun_claimed_commands(
            "Fixed the even-length median; `python3 -m unittest test_stats` passes.",
            &["python3 -m unittest -q test_stats".into()],
        )
        .is_empty());
        assert!(unrun_claimed_commands("All tests pass now.", &[]).is_empty());
        assert!(unrun_claimed_commands("I did not run `python3 -m unittest`.", &[]).is_empty());
        assert!(unrun_claimed_commands("You can run `python3 -m pytest` to verify.", &[]).is_empty());
        assert_eq!(
            unrun_claimed_commands("Ran `cargo test foo` and it passed.", &["cargo test bar".into()]),
            vec!["cargo test foo"]
        );
        assert!(unrun_claimed_commands("```bash\ncargo test unrun\n```", &[],).is_empty());
    }
}
