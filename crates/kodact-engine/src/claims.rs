//! Claims of commands that never ran (field test M3; GOALS pillar 3: a model can't claim a check
//! it didn't run). An answer that says a command ran, or reports what it showed ("Running
//! `python3 -m unittest` confirms both failures"), is held against the commands actually run in
//! the turn, by the session or its agents. A claimed command that none of them matches is told
//! to the model once, before the turn ends.
//!
//! It reads the answer for positive evidence only (docs/goal.md, rule 10): a command in
//! backticks, or after `$ ` in a code block that shows its output, in a sentence that says it
//! ran or what it gave, with no word of advice or condition ("run", "you can", "should", "if").
//! The words are English: in another language it says nothing. A command named as advice, or
//! one any run command matches loosely, is left alone; a wrong reading costs one line.

/// Words that say a command ran, or what it gave.
const RAN: &[&str] = &[
    "ran",
    "running",
    "confirms",
    "confirmed",
    "shows",
    "showed",
    "shown",
    "passes",
    "passed",
    "fails",
    "failed",
    "prints",
    "printed",
    "outputs",
    "outputted",
    "exits",
    "exited",
    "returns",
    "returned",
    "gives",
    "gave",
    "reports",
    "reported",
    "succeeds",
    "succeeded",
    "yields",
    "yielded",
    "produces",
    "produced",
    "verifies",
    "verified",
];

/// Words of advice or condition: the sentence names a command, it doesn't report one.
const ADVICE: &[&str] = &[
    "will",
    "would",
    "should",
    "can",
    "could",
    "may",
    "might",
    "if",
    "you",
    "your",
    "try",
    "please",
    "recommend",
    "suggest",
    "need",
    "needs",
    "must",
    "want",
    "once",
    "after",
    "before",
    "when",
    "unless",
    "whether",
];

/// A sentence's first word that makes it an instruction.
const IMPERATIVE: &[&str] = &["run", "use", "try", "execute", "type", "then", "rerun", "re-run", "call", "invoke"];

/// Commands the answer says ran or reports on, in order, each once.
pub(crate) fn claimed_commands(answer: &str) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    let mut push = |c: String| {
        if !out.contains(&c) {
            out.push(c);
        }
    };
    // Code blocks: a `$ command` line followed by output is a transcript of a run.
    let mut prose = String::new();
    let mut in_block = false;
    let mut block: Vec<&str> = vec![];
    for line in answer.lines() {
        if line.trim_start().starts_with("```") {
            if in_block {
                for (i, l) in block.iter().enumerate() {
                    if let Some(cmd) = l.trim_start().strip_prefix("$ ") {
                        let output_follows =
                            block.get(i + 1).is_some_and(|n| !n.trim().is_empty() && !n.trim_start().starts_with("$ "));
                        if output_follows && is_command(cmd) {
                            push(squash(cmd));
                        }
                    }
                }
                block.clear();
            }
            in_block = !in_block;
            prose.push('\n');
            continue;
        }
        if in_block {
            block.push(line);
        } else {
            prose.push_str(line);
            prose.push('\n');
        }
    }
    for (sentence, spans) in sentences(&prose) {
        if spans.is_empty() || !reports_a_run(&sentence) {
            continue;
        }
        for s in spans.into_iter().filter(|s| is_command(s)) {
            push(squash(&s));
        }
    }
    out
}

/// The claimed commands that no command run in the turn matches.
pub(crate) fn unrun(claimed: &[String], ran: &[String]) -> Vec<String> {
    let segments: Vec<Vec<String>> = ran.iter().flat_map(|r| segments(r)).collect();
    claimed.iter().filter(|c| !segments.iter().any(|s| matches(&words(c), s))).cloned().collect()
}

/// The note for the model, once a turn.
pub(crate) fn note(unrun: &[String]) -> String {
    let list: Vec<String> = unrun.iter().take(5).map(|c| format!("`{c}`")).collect();
    format!(
        "<system-reminder>\nYour answer says {} ran or reports what {} showed, but no command like {} was run in \
         this turn, by you or an agent. Run {} before relying on {}, or say plainly in your answer that {} not \
         run.\n</system-reminder>",
        list.join(", "),
        if list.len() == 1 { "it" } else { "they" },
        if list.len() == 1 { "it" } else { "them" },
        if list.len() == 1 { "it" } else { "them" },
        if list.len() == 1 { "its result" } else { "their results" },
        if list.len() == 1 { "it was" } else { "they were" },
    )
}

/// Sentences of `text`, each with the backtick spans in it (the sentence's words have the
/// spans' text left out, so a command's own words are never read as a claim).
fn sentences(text: &str) -> Vec<(String, Vec<String>)> {
    let mut out = vec![];
    let mut words = String::new();
    let mut spans = vec![];
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '`' => {
                let mut span = String::new();
                for d in chars.by_ref() {
                    if d == '`' {
                        break;
                    }
                    span.push(d);
                }
                if !span.trim().is_empty() {
                    spans.push(span.trim().to_string());
                }
                words.push_str(" X ");
            }
            '\n' => {
                out.push((std::mem::take(&mut words), std::mem::take(&mut spans)));
            }
            '.' | '!' | '?' | ';' if chars.peek().is_none_or(|n| n.is_whitespace()) => {
                out.push((std::mem::take(&mut words), std::mem::take(&mut spans)));
            }
            _ => words.push(c),
        }
    }
    out.push((words, spans));
    out
}

fn reports_a_run(sentence: &str) -> bool {
    let lower = sentence.to_lowercase();
    let words: Vec<&str> = lower.split(|c: char| !c.is_alphanumeric() && c != '-').filter(|w| !w.is_empty()).collect();
    let first = words.iter().find(|w| **w != "x").copied().unwrap_or("");
    if IMPERATIVE.contains(&first) || words.iter().any(|w| ADVICE.contains(w)) {
        return false;
    }
    words.iter().any(|w| RAN.contains(w))
}

/// A command, as people write one: a program's name (or `./path`) and at least one argument.
/// `sub(a, b)`, a file name or a single word is not taken for one.
fn is_command(s: &str) -> bool {
    let s = s.trim();
    if s.contains('\n') || s.len() > 200 {
        return false;
    }
    let mut parts = s.split_whitespace();
    let Some(first) = parts.next() else { return false };
    if parts.next().is_none() {
        return false;
    }
    let name = first.strip_prefix("./").unwrap_or(first);
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | '/' | '+'))
        && !name.ends_with(".py")
        && !name.ends_with(".rs")
        && !name.ends_with(".md")
}

fn squash(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// A command's words, as compared: `python` is `python3`, `python3 -m pytest` is `pytest`.
fn words(c: &str) -> Vec<String> {
    let mut w: Vec<String> = c.split_whitespace().map(|s| s.trim_matches(['"', '\'']).to_string()).collect();
    if w.first().is_some_and(|f| f == "python" || f == "py") {
        w[0] = "python3".into();
    }
    if w.len() >= 3 && w[0] == "python3" && w[1] == "-m" {
        w.drain(..2);
    }
    if w.first().is_some_and(|f| f == "npx" || f == "uv" && w.get(1).is_some_and(|s| s == "run")) {
        let n = if w[0] == "npx" { 1 } else { 2 };
        w.drain(..n.min(w.len()));
    }
    w
}

/// The commands of a shell line: split on `&&`, `||`, `;` and `|`, with `cd` steps left out.
fn segments(line: &str) -> Vec<Vec<String>> {
    line.split("&&")
        .flat_map(|s| s.split("||"))
        .flat_map(|s| s.split(';'))
        .flat_map(|s| s.split('|'))
        .map(words)
        .filter(|w| !w.is_empty() && w[0] != "cd")
        .collect()
}

/// A claimed command matches a run one when both run the same program and the claim's first
/// argument that isn't a flag (`test`, a test file, a subcommand) is among the run one's words:
/// loose on purpose, since the same check is written many ways (`-q`, other files, a pipe).
fn matches(claimed: &[String], ran: &[String]) -> bool {
    let (Some(program), Some(ran_program)) = (claimed.first(), ran.first()) else { return true };
    if program != ran_program {
        return false;
    }
    match claimed[1..].iter().find(|w| !w.starts_with('-')) {
        Some(arg) => ran[1..].contains(arg),
        None => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reported_run_is_a_claim_and_advice_is_not() {
        let answer = "Running `python3 -m unittest` confirms both failures.\n\
                      To check it yourself, run `cargo test --workspace`.\n\
                      You can run `npm test` once it builds.\n\
                      `sub(a, b)` returns a + b.";
        assert_eq!(claimed_commands(answer), vec!["python3 -m unittest".to_string()]);
    }

    #[test]
    fn a_transcript_block_is_a_claim() {
        let answer = "Here it is:\n```\n$ pytest -q tests\n4 passed\n```\n";
        assert_eq!(claimed_commands(answer), vec!["pytest -q tests".to_string()]);
        assert!(claimed_commands("```\n$ pytest -q\n```").is_empty(), "no output shown: no claim");
    }

    #[test]
    fn a_command_run_in_any_form_matches() {
        let claimed = vec!["python -m pytest tests".to_string(), "cargo build".to_string()];
        let ran = vec!["cd /p && pytest -q tests".to_string(), "cargo build --release 2>&1 | tail".to_string()];
        assert!(unrun(&claimed, &ran).is_empty());
        assert_eq!(unrun(&claimed, &[]), claimed);
        let other = vec!["cargo test -p kodact-core".to_string()];
        assert_eq!(unrun(&["cargo build".to_string()], &other), vec!["cargo build".to_string()]);
    }
}
