//! The independent check of a coding agent's work (contracts C18 and C12): a separate request
//! that reads the conversation as evidence, treats the agent's own words as claims, and answers
//! met, not met or impossible. `/goal` checks its condition with it after each turn; an
//! unattended run checks its request with it when the model calls Finish.

use kodact_types::{ContentBlock, Message, Role};
use serde_json::Value;

/// How much of the conversation the evaluator sees, in characters (the newest part).
const TRANSCRIPT_CHARS: usize = 60_000;
/// How much of each tool result it sees (the end, where results usually are).
const RESULT_CHARS: usize = 2_000;
/// How much room the list of failed tool calls may take.
const FAILURES_CHARS: usize = 6_000;

#[derive(Debug, Clone, PartialEq)]
pub enum Verdict {
    Met,
    NotMet,
    Impossible,
    /// No verdict could be read: no answer at all (a reply its cap cut off while it reasoned),
    /// text that isn't a JSON object, or a verdict it doesn't know. It says nothing about the
    /// work, so it is never a pass, and never a "not met" that sends the model back to work.
    Unclear,
}

/// Read the evaluator's answer: a JSON object, tolerating text around it. A
/// `met` with no evidence is not a pass: the check has to point at tool output.
/// An answer that holds no verdict is [`Verdict::Unclear`].
pub fn parse_verdict(text: &str) -> (Verdict, String) {
    if text.trim().is_empty() {
        return (Verdict::Unclear, "the check wrote no answer".into());
    }
    let json = text.find('{').zip(text.rfind('}')).filter(|(a, b)| a < b).map(|(a, b)| &text[a..=b]);
    if let Some(v) = json.and_then(|j| serde_json::from_str::<Value>(j).ok()) {
        let reason = v.get("reason").and_then(Value::as_str).unwrap_or("").trim().to_string();
        let evidence = v
            .get("evidence")
            .and_then(Value::as_array)
            .is_some_and(|e| e.iter().any(|x| x.as_str().is_some_and(|s| !s.trim().is_empty())));
        let verdict = match v.get("verdict").and_then(Value::as_str).map(|s| s.to_ascii_lowercase()) {
            Some(s) if s == "met" && !evidence => {
                return (Verdict::NotMet, "the check named no tool output that shows it".into());
            }
            Some(s) if s == "met" => Verdict::Met,
            Some(s) if s == "impossible" => Verdict::Impossible,
            Some(s) if s == "not_met" || s == "not met" => Verdict::NotMet,
            _ => return (Verdict::Unclear, "the check gave no clear verdict".into()),
        };
        return (verdict, reason);
    }
    if text.contains('{') && !text[text.find('{').unwrap_or(0)..].contains('}') {
        return (Verdict::Unclear, "the check's answer was cut off".into());
    }
    (Verdict::Unclear, "the check's answer could not be read".into())
}

/// The reason of an explicit "not met" verdict, and `None` for anything else: met, impossible,
/// text that isn't a complete JSON object (cut off by the output cap, prose around braces), a
/// missing or unknown verdict. For callers that must fail open: only the checker's own finding
/// sends work back, never a parse fallback of [`parse_verdict`].
pub fn explicit_not_met(text: &str) -> Option<String> {
    let json = text.find('{').zip(text.rfind('}')).filter(|(a, b)| a < b).map(|(a, b)| &text[a..=b])?;
    let v = serde_json::from_str::<Value>(json).ok()?;
    let verdict = v.get("verdict").and_then(Value::as_str)?.to_ascii_lowercase();
    if verdict != "not_met" && verdict != "not met" {
        return None;
    }
    let reason = v.get("reason").and_then(Value::as_str).unwrap_or("").trim().to_string();
    Some(if reason.is_empty() { "the check gave no reason".into() } else { reason })
}

pub const EVALUATOR_PROMPT: &str = "You are the independent checker of a coding agent's goal. Decide whether the \
goal holds now, using only evidence: the tool calls in the transcript and what they returned (command output, exit \
codes, test runs, file contents, diffs).\n\n\
Rules:\n\
- AGENT lines are claims, not evidence. A summary, report or checklist the agent wrote proves nothing by itself: \
check every claim the goal depends on against TOOL RESULT lines.\n\
- A TOOL ERROR, a non-zero exit code, or a sub-agent result that starts with FAILED means that piece of work did \
not happen, unless a later successful tool result shows it was done again.\n\
- Details the agent states that no tool result shows (counts, test totals, names, file contents) are unverified. \
If the goal depends on them, it is not met.\n\
- If the goal names a check (tests pass, a build succeeds, a file exists), the transcript must show that check \
succeeding after the last change.\n\
- A HARNESS line is the agent harness's own record of the last turn (which changed files no check has run on, \
whether the last check passed or failed). It is evidence, and it outranks an AGENT claim that contradicts it.\n\
- Judge the goal as the person stated it. A requirement must come from the request's words or be plainly implied \
by them. Never answer not_met for work the request did not ask for, and never require an action that cannot be \
undone and that the request did not name (rewriting version-control history, deleting data, force-pushing). \
If such extra work seems wise, say so in the reason and still answer \
met when what was asked holds. When one reading of the request needs such an action and another does not, judge \
the one that does not and name the other in the reason.\n\
- When in doubt about whether what was asked holds, the answer is not_met.\n\n\
Reply with only a JSON object: {\"verdict\": \"met\" | \"not_met\" | \"impossible\", \"evidence\": [\"the \
tool results that prove it, quoted or closely paraphrased\"], \"reason\": \"one or two sentences\"}.\n\
- met: the evidence shows the goal holds now. A met verdict with no evidence counts as not_met.\n\
- impossible: it can't be reached from here (it contradicts itself, needs access or information the agent can't \
get, or the work showed it can't be done).\n\
- not_met: anything else; the reason says what is still missing or unproven.";

fn tail(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    let mut start = s.len() - max;
    while !s.is_char_boundary(start) {
        start += 1;
    }
    format!("…{}", &s[start..])
}

fn is_reminder(text: &str) -> bool {
    text.trim_start().starts_with("<system-reminder>")
}

/// The conversation for the evaluator: prompts, replies, tool calls with their
/// input, and the end of each tool result, labelled with its tool. The newest
/// part when it is long, after a list of every failed tool call, so a failure
/// early in a long session can't be cut off.
pub fn evaluator_transcript(messages: &[Message]) -> String {
    let mut names: std::collections::HashMap<&str, &str> = std::collections::HashMap::new();
    for m in messages {
        for b in &m.content {
            if let ContentBlock::ToolUse { id, name, .. } = b {
                names.insert(id.as_str(), name.as_str());
            }
        }
    }
    let last_agent = messages.iter().rposition(|m| {
        m.role == Role::Assistant
            && m.content.iter().any(|b| matches!(b, ContentBlock::Text { text, .. } if !text.trim().is_empty()))
    });
    let mut out = String::new();
    let mut failures = vec![];
    for (i, m) in messages.iter().enumerate() {
        for b in &m.content {
            match (m.role, b) {
                (Role::User, ContentBlock::Text { text, .. }) if !is_reminder(text) => {
                    out.push_str(&format!("USER: {}\n\n", text.trim()));
                }
                (Role::User, ContentBlock::ToolResult { tool_use_id, content, is_error, .. }) => {
                    let name = names.get(tool_use_id.as_str()).copied().unwrap_or("tool");
                    let text = content.to_text();
                    let failed = *is_error == Some(true) || text.trim_start().starts_with("FAILED");
                    if failed {
                        failures.push(format!("- {name}: {}", first_chars(text.trim(), 300)));
                    }
                    let tag = if failed { "TOOL ERROR" } else { "TOOL RESULT" };
                    out.push_str(&format!("{tag} ({name}): {}\n\n", tail(text.trim(), RESULT_CHARS)));
                }
                (Role::Assistant, ContentBlock::Text { text, .. }) if !text.trim().is_empty() => {
                    let tag = if Some(i) == last_agent { "AGENT (final message; claims to check)" } else { "AGENT" };
                    out.push_str(&format!("{tag}: {}\n\n", text.trim()));
                }
                (Role::Assistant, ContentBlock::ToolUse { name, input, .. }) => {
                    out.push_str(&format!("TOOL CALL {name}: {}\n\n", tail(&input.to_string(), RESULT_CHARS)));
                }
                _ => {}
            }
        }
    }
    let body = tail(out.trim_end(), TRANSCRIPT_CHARS);
    if failures.is_empty() {
        return body;
    }
    let list = tail(&failures.join("\n"), FAILURES_CHARS);
    format!("FAILED TOOL CALLS in this session, oldest first:\n{list}\n\nTRANSCRIPT:\n{body}")
}

fn first_chars(s: &str, max: usize) -> String {
    let one: String = s.chars().take(max).collect();
    if one.len() < s.len() {
        format!("{}…", one.replace('\n', " "))
    } else {
        one.replace('\n', " ")
    }
}

/// What KodAct itself recorded about the last turn's changes, for the evaluator: the same
/// state the verification reminder and the result's `verification` field are decided on. Said
/// only where it bears on a goal: changes nobody checked, how the last check ended, and the
/// files the turn's request asks for that don't exist (`missing`, the result's
/// `verification.missing`). A turn that changed nothing and left nothing missing says nothing
/// (an earlier turn's changes are in the transcript).
/// The most near-missed literals of a request reported, the longest literal worth reporting, and
/// the longest one still short enough for a near miss to mean anything.
const NEAR_MOST: usize = 5;
const LITERAL_CHARS: usize = 60;
const NEAR_CHARS: usize = 24;

/// Text a request shows as literal: a backtick span, or a line of an indented or fenced block.
/// Plain names (a word of letters, digits, dots, dashes, slashes or underscores: a file, a
/// function, a flag) are left out — a request names them to point at something, not as content to
/// put somewhere, and they are in its prose as often as in its code. So is anything with a
/// placeholder in it (`FLAG{...}`, `"x0": <value>`): the request shows the shape, not the text.
pub fn request_literals(request: &str) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    let mut push = |raw: &str| {
        let lit = raw.trim();
        let plain_name = !lit.is_empty()
            && lit.chars().all(|c| c.is_ascii_alphanumeric() || "._/-".contains(c))
            && !lit.contains(char::is_whitespace);
        let placeholder = lit.contains("...")
            || lit.split_once('<').is_some_and(|(_, after)| after.contains('>'))
            || lit.contains("[integer]");
        if lit.chars().count() >= 2
            && lit.chars().count() <= LITERAL_CHARS
            && !plain_name
            && !placeholder
            && lit.chars().any(|c| !c.is_whitespace())
            && !out.iter().any(|o| o == lit)
        {
            out.push(lit.to_string());
        }
    };
    // Backtick spans, the longest run of backticks first so a fenced block's own line is read.
    let mut rest = request;
    while let Some(open) = rest.find('`') {
        let after = &rest[open + 1..];
        let ticks = 1 + after.chars().take_while(|c| *c == '`').count();
        let body = &after[ticks - 1..];
        let fence = "`".repeat(ticks);
        match body.find(fence.as_str()) {
            Some(end) => {
                for line in body[..end].lines() {
                    push(line);
                }
                rest = &body[end + ticks..];
            }
            // An unclosed backtick: nothing after it is a span.
            None => break,
        }
    }
    // Lines of an indented block, as a request that lays out the lines to write writes them. A
    // list marker and a short label before them are the request's own prose, not the content:
    // "+ Exit: :wq or :x" asks for `:wq` or for `:x`.
    for line in request.lines() {
        let indent = line.len() - line.trim_start().len();
        if indent < 4 {
            continue;
        }
        let mut body = line.trim();
        for marker in ["+ ", "- ", "* "] {
            body = body.strip_prefix(marker).unwrap_or(body);
        }
        if let Some((label, after)) = body.split_once(": ") {
            let words = label.split_whitespace().count();
            if words <= 3 && label.chars().all(|c| c.is_ascii_alphabetic() || c.is_whitespace()) {
                body = after.trim();
            }
        }
        match body.split_once(" or ") {
            Some((a, b)) if !b.contains(' ') => {
                push(a);
                push(b);
            }
            _ => push(body),
        }
    }
    out
}

/// A literal with its punctuation and case taken away: what two spellings of the same text share.
fn bare(text: &str) -> String {
    text.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

/// Of the short literals a request shows, those no tool result in the run has as written, while one
/// has the same letters and digits in another case or with other punctuation around them: the run
/// wrote `wq` where the request asked for `:wq`, and nothing it ran ever produced what was asked.
/// A near miss is reported; a literal simply absent is not, because a request names plenty of text
/// that belongs in no output of its own (a command it describes, a sentence about the task), and
/// saying so of each would bury the one that matters.
pub fn literals_near_missed(request: &str, messages: &[Message]) -> Vec<String> {
    let literals: Vec<String> =
        request_literals(request).into_iter().filter(|l| l.chars().count() <= NEAR_CHARS).collect();
    if literals.is_empty() {
        return vec![];
    }
    let mut results = String::new();
    for m in messages {
        for b in &m.content {
            if let ContentBlock::ToolResult { content, .. } = b {
                results.push_str(&content.to_text());
                results.push('\n');
            }
        }
    }
    let bare_results = bare(&results);
    literals
        .into_iter()
        .filter(|l| {
            let b = bare(l);
            b.chars().count() >= 2 && !results.contains(l.as_str()) && bare_results.contains(&b)
        })
        .take(NEAR_MOST)
        .collect()
}

/// What [`literals_near_missed`] found, as its own HARNESS line for the checker; empty for none.
pub fn near_miss_note(near_missed: &[String]) -> String {
    if near_missed.is_empty() {
        return String::new();
    }
    let shown = near_missed.iter().map(|l| format!("`{l}`")).collect::<Vec<_>>().join(", ");
    format!(
        "\n\nHARNESS: the request shows {shown}, and no tool result in this run has it as written, though one has \
         the same letters with other punctuation or in another case. Where the request asks for that text itself, \
         what was written is not it."
    )
}

pub fn harness_note(state: Option<&crate::Verified>, missing: &[String]) -> String {
    use crate::Verified;
    // What the tracker counts, said where it says nothing was checked: a run it didn't recognize
    // can still be one, and the checker weighs the transcript.
    let counts = " The tracker counts as a check a test or build command, a run of a changed file, of a program \
                  on one, or of a shell script with a line that checks one; another run may still be one, judge it from \
                  the transcript.";
    let mut said = match state {
        Some(Verified::Unchecked { files, shell: false }) if !files.is_empty() => {
            format!("in the last turn these files changed and no check has run since: {}.{counts}", files.join(", "))
        }
        Some(Verified::Unchecked { .. }) => {
            format!("in the last turn files changed through shell commands and no check has run since.{counts}")
        }
        Some(Verified::Failed { command }) => {
            format!("the last check (`{command}`) failed, and nothing changed after it.")
        }
        Some(Verified::Passed { command }) => {
            format!("the last check (`{command}`) passed, and nothing changed after it.")
        }
        Some(Verified::Ran { command }) => {
            format!(
                "the last check (`{command}`) ran and nothing changed after it, but the command hides the check's \
                 exit code (a pipe, or commands after it), so whether it passed is not known."
            )
        }
        _ => String::new(),
    };
    if !missing.is_empty() {
        let files = missing.join(", ");
        said = if said.is_empty() {
            format!("files the last request names don't exist: {files}.")
        } else {
            format!("{said} Files the last request names don't exist: {files}.")
        };
    }
    if said.is_empty() {
        return String::new();
    }
    format!("\n\nHARNESS: {said}")
}

/// What the finish check asks its model about a Finish: the request, the conversation as
/// evidence, the harness's own lines (`harness`, from [`harness_note`]) and the request's
/// near-missed literals. The live check and `kodact-eval replay-check` both build it here, so a
/// replay of an archived run asks what the check would ask.
pub fn finish_check_question(request: &str, messages: &[Message], harness: &str) -> String {
    let request = request.trim();
    let transcript = evaluator_transcript(messages);
    let near = near_miss_note(&literals_near_missed(request, messages));
    format!(
        "Goal: the request below is done as stated, every requirement it names met.\n\nRequest:\n{request}\n\n\
         Transcript:\n{transcript}{harness}{near}"
    )
}

/// The finish check's verdict from its model's reply, as its `finish_check` event records it:
/// `not_met` (the only one that sends the work back), `met`, `impossible` or `unclear`, and the
/// reason. A reply that its `max_tokens` cap cut off before any verdict says so.
pub fn finish_check_verdict(text: &str, cut_off: bool, max_tokens: u32) -> (&'static str, String) {
    if let Some(reason) = explicit_not_met(text) {
        return ("not_met", reason);
    }
    let (verdict, mut reason) = parse_verdict(text);
    let label = match verdict {
        Verdict::Met => "met",
        Verdict::Impossible => "impossible",
        Verdict::NotMet | Verdict::Unclear => "unclear",
    };
    if cut_off && label == "unclear" {
        reason = format!("{reason}: the reply reached its {max_tokens}-token cap before a verdict");
    }
    (label, reason)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What a request shows as literal text: backtick spans and the lines of an indented block,
    /// with a list marker, a short label and alternatives read off them. Names and placeholders are
    /// not literals: a request points at them, it doesn't ask for them as text.
    #[test]
    fn a_requests_literals_are_its_code_not_its_names() {
        let req = "Save your script as /app/apply_macros.vim. It must contain ONLY:\n\
                   \x20   + Macro execution: :%normal! @a\n\
                   \x20   + Exit: :wq or :x\n\
                   Run it with `vim -Nu NONE -n -Es /app/input.csv`, and keep `FLAG{...}` out of it.";
        let lits = request_literals(req);
        assert!(lits.contains(&":wq".to_string()) && lits.contains(&":x".to_string()), "{lits:?}");
        assert!(lits.contains(&":%normal! @a".to_string()), "the label is prose, the command is not: {lits:?}");
        assert!(lits.contains(&"vim -Nu NONE -n -Es /app/input.csv".to_string()), "{lits:?}");
        assert!(!lits.iter().any(|l| l.contains("FLAG")), "a placeholder is not literal text: {lits:?}");
        assert!(!lits.iter().any(|l| l == "/app/apply_macros.vim"), "a name is not literal text: {lits:?}");
    }

    /// A literal the run never produced as written, while it produced the same letters with other
    /// punctuation, is reported; one it produced, and one nothing resembles, are not.
    #[test]
    fn a_near_missed_literal_is_reported_and_an_absent_one_is_not() {
        let req = "The script must end with `:wq`, print `All done`, and mention `:oldfiles` somewhere.";
        let result = |text: &str| {
            Message::user(vec![ContentBlock::ToolResult {
                tool_use_id: "t1".into(),
                content: kodact_types::ToolResultContent::Text(text.into()),
                is_error: None,
                cache_control: None,
            }])
        };
        let msgs = vec![result("1\twq\n2\tAll done")];
        assert_eq!(literals_near_missed(req, &msgs), vec![":wq".to_string()], "`:wq` was written as `wq`");
        let msgs = vec![result("1\t:wq\n2\tAll done")];
        assert!(literals_near_missed(req, &msgs).is_empty(), "written as asked");
        assert!(literals_near_missed(req, &[]).is_empty(), "nothing ran");
        let note = near_miss_note(&[":wq".to_string()]);
        assert!(note.contains("HARNESS: the request shows `:wq`"), "{note}");
        assert!(note.contains("no tool result in this run has it as written"), "{note}");
    }

    /// The checker judges the request as stated: no demand for work it did not ask for, and none
    /// for an action that can't be undone. Sent with every check, for any model.
    #[test]
    fn the_prompt_judges_the_request_as_stated_and_never_demands_irreversible_extras() {
        let p = EVALUATOR_PROMPT;
        assert!(p.contains("as the person stated it"), "{p}");
        assert!(p.contains("Never answer not_met for work the request did not ask for"), "{p}");
        for irreversible in ["cannot be undone", "rewriting version-control history", "deleting data", "force-pushing"]
        {
            assert!(p.contains(irreversible), "missing {irreversible:?}");
        }
        assert!(p.contains("still answer met"), "extra work may be advised in the reason: {p}");
        assert!(p.contains("judge the one that does not and name the other in the reason"), "{p}");
        // The rest of the rules stand: an unproven claim is not a pass.
        assert!(p.contains("When in doubt about whether what was asked holds, the answer is not_met."));
        // Kept short: it goes with every check.
        assert!(p.len() < 3_200, "{} bytes", p.len());
    }
}
