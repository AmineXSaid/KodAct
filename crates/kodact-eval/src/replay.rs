//! `kodact-eval replay-check`: the finish check asked again on archived Harbor runs, and its
//! verdicts set against what the tests found (docs/GOALS.md, pillar 3).
//!
//! A Harbor job keeps, per trial, the task (`agent/instruction.txt`), KodAct's stream
//! (`agent/kodact.jsonl`) and the tests' verdict. `evals/harbor/report.py` writes the job's
//! `report.md`, whose data names each trial's folder and outcome: passed, false success, failed
//! otherwise, or none outside the valid trials. A valid trial is replayed when the check judged
//! one of its Finish claims, or when the claim that ended its run is `verified` (one the check
//! skipped: the last fifth of the time). The replay rebuilds what the check read (the prompt, then
//! every message of the stream before the check ran, or up to that Finish), asks the checking
//! model the check's own question under the check's own rules or a variant of them, and reads the
//! verdict as the check does. A variant that sends back more false successes and few passes
//! catches more; where the live check ran, its verdicts show how close the replay comes to it.
//!
//! What a replay can't rebuild: the harness lines of runs from before the check recorded them
//! (the replay shows none), and a history the run compacted before its check (the replay shows
//! the whole stream). The summary counts both.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Context;
use futures::StreamExt;
use kodact_api::{Provider, Timed};
use kodact_types::{ContentBlock, Message, MessagesRequest, Role, StopReason, SystemBlock};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

/// What the tests made of a trial's work, as report.py names it.
pub const OUTCOMES: [&str; 3] = ["passed", "false success", "failed otherwise"];
/// The check's verdicts, by what they do: only "not met" sends the work back.
const VERDICTS: [&str; 3] = ["met", "not met", "other"];

/// One Finish to check again.
#[derive(Debug, Clone)]
pub struct Case {
    pub job: String,
    pub trial: String,
    /// One of [`OUTCOMES`].
    pub outcome: String,
    pub request: String,
    /// The run's model (`agent/run.json`), which the check used unless another was set.
    pub model: Option<String>,
    pub parts: Parts,
}

/// What a run's stream gives a replay of its finish check.
#[derive(Debug, Clone, Default)]
pub struct Parts {
    /// The conversation the check read: the prompt, then the stream's messages before it.
    pub messages: Vec<Message>,
    /// The live check's verdict, when one ran.
    pub live: Option<String>,
    /// The live check's reply cap.
    pub max_tokens: Option<u32>,
    /// The harness lines the live check showed, when its event recorded them.
    pub harness: Option<String>,
    /// The run compacted its history before the check: the live check read a summary where the
    /// replay reads every message.
    pub compacted: bool,
}

/// The part of a KodAct stream that the finish check read, and what the live check recorded: the
/// history as it stood when the live check ran or, where none ran, after the Finish that ended the
/// run. `None` when that claim isn't `verified`, or the run ended with no claim: no check would
/// have run on it.
pub fn case_parts(stream: &str, request: &str) -> Option<Parts> {
    let mut parts = Parts { messages: vec![Message::user_text(request)], ..Default::default() };
    let mut compacted_at: Option<usize> = None;
    // Each Finish call, and whether it claims `verified`.
    let mut finishes: std::collections::HashMap<String, bool> = Default::default();
    // The last Finish the engine took (not one refused for coming with other tools): the history's
    // length after its answer, and its claim.
    let mut taken: Option<(usize, bool)> = None;
    // The claim that ended the run, in its result: the one the report counts.
    let mut ended_verified = false;
    let mut checked: Option<usize> = None;
    for line in stream.lines() {
        let Ok(ev) = serde_json::from_str::<Value>(line) else { continue };
        match ev["type"].as_str() {
            // A sub-agent's messages are in its own history, not the session's.
            Some("assistant" | "user") if ev["parent_tool_use_id"].is_null() => {
                let Ok(m) = serde_json::from_value::<Message>(ev["message"].clone()) else { continue };
                if m.role == Role::Assistant {
                    for b in &m.content {
                        if let ContentBlock::ToolUse { id, name, input, .. } = b {
                            if name == kodact_engine::finish::NAME {
                                finishes.insert(id.clone(), kodact_engine::finish::claim(input)["verified"] == true);
                            }
                        }
                    }
                }
                let took = match m.role {
                    Role::User => m.content.iter().find_map(|b| match b {
                        ContentBlock::ToolResult { tool_use_id, is_error, .. } if *is_error != Some(true) => {
                            finishes.get(tool_use_id).copied()
                        }
                        _ => None,
                    }),
                    _ => None,
                };
                parts.messages.push(m);
                if let Some(verified) = took {
                    taken = Some((parts.messages.len(), verified));
                }
            }
            Some("result") => ended_verified = ev["finish"]["verified"] == true,
            Some("system") if ev["subtype"] == "compact_boundary" => {
                compacted_at.get_or_insert(parts.messages.len());
            }
            // The live check: it read the history as it stood when it ran.
            Some("system") if ev["subtype"] == "verification" && ev["kind"] == "finish_check" => {
                parts.live = ev["verdict"].as_str().map(str::to_string);
                parts.max_tokens = ev["max_tokens"].as_u64().and_then(|n| u32::try_from(n).ok());
                parts.harness = ev["harness"].as_str().map(str::to_string);
                checked = Some(parts.messages.len());
                break;
            }
            _ => {}
        }
    }
    let end = match (checked, taken) {
        (Some(at), _) => at,
        (None, Some((at, true))) if ended_verified => at,
        _ => return None,
    };
    parts.messages.truncate(end);
    parts.compacted = compacted_at.is_some_and(|at| at <= end);
    Some(parts)
}

/// The data block of a report.md that report.py wrote: the last ```json fence.
pub fn report_data(report: &str) -> Option<Value> {
    let start = report.rfind("```json\n")? + "```json\n".len();
    let end = start + report[start..].find("\n```")?;
    serde_json::from_str(&report[start..end]).ok()
}

/// The Finish claims of one job's valid trials, how many valid trials made none, and how many have
/// no KodAct stream (a run of another harness, which report.py also reads).
pub struct Job {
    pub name: String,
    pub cases: Vec<Case>,
    pub unclaimed: usize,
    pub no_stream: usize,
}

pub fn load_job(dir: &Path) -> anyhow::Result<Job> {
    let path = dir.join("report.md");
    let text = std::fs::read_to_string(&path).with_context(|| {
        format!("{}: no report.md; run `python3 evals/harbor/report.py {}` first", dir.display(), dir.display())
    })?;
    let data = report_data(&text).with_context(|| format!("{}: no data block", path.display()))?;
    let name = data["job"].as_str().map(str::to_string).unwrap_or_else(|| dir.display().to_string());
    let mut job = Job { name, cases: vec![], unclaimed: 0, no_stream: 0 };
    for t in data["per_trial"].as_array().into_iter().flatten() {
        let trial = t["trial"].as_str().with_context(|| {
            format!(
                "{}: its trials have no folder names; run evals/harbor/report.py from this checkout again",
                path.display()
            )
        })?;
        // Outside the valid trials (no verdict on the harness): nothing to judge a check by.
        let Some(outcome) = t["outcome"].as_str() else { continue };
        let at = dir.join(trial).join("agent");
        let (Ok(request), Ok(stream)) =
            (std::fs::read_to_string(at.join("instruction.txt")), std::fs::read_to_string(at.join("kodact.jsonl")))
        else {
            job.no_stream += 1;
            continue;
        };
        let model = std::fs::read_to_string(at.join("run.json"))
            .ok()
            .and_then(|s| serde_json::from_str::<Value>(&s).ok())
            .and_then(|v| v["model"].as_str().map(str::to_string));
        match case_parts(&stream, &request) {
            Some(parts) => job.cases.push(Case {
                job: job.name.clone(),
                trial: trial.to_string(),
                outcome: outcome.to_string(),
                request,
                model,
                parts,
            }),
            None => job.unclaimed += 1,
        }
    }
    Ok(job)
}

/// How to ask.
pub struct Options {
    /// The checker's rules: the check's own (`EVALUATOR_PROMPT`) or a variant.
    pub rules: String,
    /// The checking model; each run's own when `None`.
    pub model: Option<String>,
    /// A reply cap for every check; the live check's when `None`, else the model's.
    pub max_tokens: Option<u32>,
    /// How long a check may take.
    pub timeout: Duration,
    /// Checks in flight at once.
    pub jobs: usize,
}

/// One check asked again.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Replayed {
    pub job: String,
    pub trial: String,
    pub outcome: String,
    /// The live check's verdict, when one ran.
    pub live: Option<String>,
    /// `met`, `not_met`, `impossible`, `unclear`, `timeout` or `error`.
    pub verdict: String,
    pub reason: String,
    pub model: String,
    pub max_tokens: u32,
    pub question_bytes: usize,
    pub secs: f64,
    pub output_tokens: u64,
    pub harness_recorded: bool,
    pub compacted: bool,
}

/// The question a case asks, as the live check builds it.
pub fn question(case: &Case) -> String {
    kodact_engine::judge::finish_check_question(
        &case.request,
        &case.parts.messages,
        case.parts.harness.as_deref().unwrap_or(""),
    )
}

/// Ask every case's check again, `opts.jobs` at a time; the results keep the cases' order.
pub async fn replay(cases: Vec<Case>, provider: Arc<dyn Provider>, opts: &Options) -> Vec<Replayed> {
    futures::stream::iter(cases)
        .map(|case| {
            let provider = provider.clone();
            async move { ask(&case, provider.as_ref(), opts).await }
        })
        .buffered(opts.jobs.max(1))
        .collect()
        .await
}

async fn ask(case: &Case, provider: &dyn Provider, opts: &Options) -> Replayed {
    let model = kodact_api::resolve_model(&opts.model.clone().or_else(|| case.model.clone()).unwrap_or_default());
    let question = question(case);
    let max_tokens = opts
        .max_tokens
        .or(case.parts.max_tokens)
        .unwrap_or_else(|| kodact_api::models::model_info_or_default(&model).max_output);
    let req = MessagesRequest {
        model: model.clone(),
        max_tokens,
        messages: vec![Message::user(vec![ContentBlock::text(question.clone())])],
        system: vec![SystemBlock::text(opts.rules.clone())],
        tools: vec![],
        tool_choice: None,
        thinking: None,
        temperature: None,
        metadata: None,
        output_config: None,
        speed: None,
        stream: true,
        betas: vec![],
        carry_reasoning: false,
    };
    let started = Instant::now();
    let cancel = CancellationToken::new();
    let t = opts.timeout;
    let (verdict, reason, output_tokens) = match kodact_api::complete_timed(provider, req, &cancel, t, t, t).await {
        Ok(Timed::Done(m)) => {
            let text = m.content.iter().filter_map(|b| b.as_text()).collect::<Vec<_>>().join("");
            let cut_off = m.stop_reason == Some(StopReason::MaxTokens);
            let (label, reason) = kodact_engine::judge::finish_check_verdict(&text, cut_off, max_tokens);
            (label.to_string(), reason, m.usage.output_tokens)
        }
        Ok(Timed::TimedOut(partial)) => {
            let tokens = partial.map(|p| p.usage.output_tokens).unwrap_or(0);
            ("timeout".to_string(), format!("no verdict within {} s", t.as_secs()), tokens)
        }
        Err(e) => ("error".to_string(), e.to_string(), 0),
    };
    Replayed {
        job: case.job.clone(),
        trial: case.trial.clone(),
        outcome: case.outcome.clone(),
        live: case.parts.live.clone(),
        verdict,
        reason,
        model,
        max_tokens,
        question_bytes: question.len(),
        secs: (started.elapsed().as_secs_f64() * 10.0).round() / 10.0,
        output_tokens,
        harness_recorded: case.parts.harness.is_some(),
        compacted: case.parts.compacted,
    }
}

/// A verdict as it acts: "not met" sends the work back, "met" lets it stand, anything else
/// (impossible, unclear, timeout, error) lets it stand unjudged.
fn acts(verdict: &str) -> &'static str {
    match verdict {
        "met" => "met",
        "not_met" => "not met",
        _ => "other",
    }
}

fn duration(secs: f64) -> String {
    let s = secs.round() as u64;
    if s >= 60 {
        format!("{}m{:02}s", s / 60, s % 60)
    } else {
        format!("{s}s")
    }
}

/// What the cases are, before any is asked: counts by outcome, and what they would send.
pub fn render_plan(jobs: &[Job], cases: &[Case]) -> String {
    let by = |o: &str| cases.iter().filter(|c| c.outcome == o).count();
    let bytes: usize = cases.iter().map(|c| question(c).len()).sum();
    let unclaimed: usize = jobs.iter().map(|j| j.unclaimed).sum();
    let live = cases.iter().filter(|c| c.parts.live.is_some()).count();
    format!(
        "{} checks from {} job{}: {} passed, {} false successes, {} failed otherwise ({unclaimed} valid {} made no \
         verified claim{}); the live check judged {live}; {} KB of questions, besides the rules each",
        cases.len(),
        jobs.len(),
        if jobs.len() == 1 { "" } else { "s" },
        by("passed"),
        by("false success"),
        by("failed otherwise"),
        trials(unclaimed),
        no_stream(jobs),
        bytes / 1000
    )
}

/// The valid trials with no KodAct stream, said only when there are some.
fn no_stream(jobs: &[Job]) -> String {
    match jobs.iter().map(|j| j.no_stream).sum::<usize>() {
        0 => String::new(),
        n => format!(", {n} more had no KodAct stream"),
    }
}

fn trials(n: usize) -> &'static str {
    if n == 1 {
        "trial"
    } else {
        "trials"
    }
}

/// The replay's verdicts against the tests, and against the live check where it ran.
pub fn render(results: &[Replayed], jobs: &[Job], rules: &str) -> String {
    let mut out = vec!["# Finish check, replayed".to_string(), String::new()];
    let names: Vec<&str> = jobs.iter().map(|j| j.name.as_str()).collect();
    let unclaimed: usize = jobs.iter().map(|j| j.unclaimed).sum();
    out.push(format!("- jobs: {}", names.join(", ")));
    out.push(format!(
        "- checks: {}, each a valid trial's `verified` claim that the live check judged or that ended the run \
         ({unclaimed} more valid {} had none{})",
        results.len(),
        trials(unclaimed),
        no_stream(jobs)
    ));
    out.push(format!("- rules: {rules}"));
    // Where the replay can't ask what the live check did, said only when it happened.
    let unrecorded = results.iter().filter(|r| !r.harness_recorded).count();
    let compacted = results.iter().filter(|r| r.compacted).count();
    let mut approximate = vec![];
    if unrecorded > 0 {
        approximate.push(format!(
            "{unrecorded} with no harness lines recorded (no live check, or one from before they were): the replay \
             showed none"
        ));
    }
    if compacted > 0 {
        approximate.push(format!("{compacted} compacted before the check: the replay showed the whole stream"));
    }
    if !approximate.is_empty() {
        out.push(format!("- approximate: {}", approximate.join("; ")));
    }
    out.push(String::new());
    out.push("| tests | checks | met | not met | other |".into());
    out.push("|---|---|---|---|---|".into());
    let count = |o: &str, v: &str| results.iter().filter(|r| r.outcome == o && acts(&r.verdict) == v).count();
    for o in OUTCOMES {
        let n = results.iter().filter(|r| r.outcome == o).count();
        if n > 0 {
            let cells: Vec<String> = VERDICTS.iter().map(|v| count(o, v).to_string()).collect();
            out.push(format!("| {o} | {n} | {} |", cells.join(" | ")));
        }
    }
    let total = |o: &str| results.iter().filter(|r| r.outcome == o).count();
    out.push(String::new());
    out.push(format!(
        "- sent back: {} of the {} false successes, and {} of the {} passes",
        count("false success", "not met"),
        total("false success"),
        count("passed", "not met"),
        total("passed")
    ));
    let live: Vec<&Replayed> = results.iter().filter(|r| r.live.is_some()).collect();
    if !live.is_empty() {
        let same = live.iter().filter(|r| acts(r.live.as_deref().unwrap_or("")) == acts(&r.verdict)).count();
        let only = |replay: bool, o: &str| {
            live.iter()
                .filter(|r| r.outcome == o)
                .filter(|r| {
                    let (now, then) =
                        (acts(&r.verdict) == "not met", acts(r.live.as_deref().unwrap_or("")) == "not met");
                    if replay {
                        now && !then
                    } else {
                        then && !now
                    }
                })
                .count()
        };
        out.push(format!(
            "- against the live check, on the {} it judged: the same in {same}; \"not met\" from the replay alone on {} \
             false successes and {} passes, from the live check alone on {} and {}",
            live.len(),
            only(true, "false success"),
            only(true, "passed"),
            only(false, "false success"),
            only(false, "passed")
        ));
    }
    let never = results.iter().filter(|r| r.live.is_none()).count();
    if never > 0 {
        let caught =
            results.iter().filter(|r| r.live.is_none() && r.outcome == "false success" && r.verdict == "not_met");
        let fs = results.iter().filter(|r| r.live.is_none() && r.outcome == "false success").count();
        out.push(format!(
            "- claims the live check never judged (it is skipped in the last fifth of the time, and on a Finish another \
             note answered): {never}; sent back {} of their {fs} false successes",
            caught.count()
        ));
    }
    if !results.is_empty() {
        let secs: f64 = results.iter().map(|r| r.secs).sum();
        let tokens: u64 = results.iter().map(|r| r.output_tokens).sum();
        out.push(format!(
            "- {} checks: {} in all, {tokens} output tokens, {} a check",
            results.len(),
            duration(secs),
            duration(secs / results.len() as f64)
        ));
    }
    out.push(String::new());
    out.join("\n")
}
