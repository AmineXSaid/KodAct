use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use futures::StreamExt;
use kodact_api::models::{model_info, ModelInfo};
use kodact_api::{ApiError, MessageAccumulator, Provider};
use kodact_hooks::{Exit2Effect, HookEvent, HookRunner};
use kodact_permissions::Engine as PermEngine;
use kodact_session::{FileHistory, Transcript};
use kodact_tools::{ToolContext, ToolRegistry};
use kodact_types::sdk::{PermissionDenial, ResultSubtype};
use kodact_types::{
    ApiMessage, ContentBlock, Message, MessageContent, MessagesRequest, StopReason, StreamEvent, SystemBlock, Usage,
};
use serde_json::{json, Map, Value};
use tokio_util::sync::CancellationToken;

use crate::events::{EngineEvent, EventSink, NoticeLevel, PermissionPrompter};
use crate::handback::{self, Handback};
use crate::request::{apply_cache_breakpoints, normalize};
use crate::snapshot::{EngineSnapshot, RequestParts, TurnProgress};
use crate::{INTERRUPT_MARKER, INTERRUPT_MARKER_TOOLS};

/// Sent with every prompt while plan mode is on.
const PLAN_MODE_REMINDER: &str = "Plan mode is active. The user wants a plan before any change: explore with \
read-only tools only (no edits, no writes, no commands that change anything); reads are free anywhere, in \
the project, elsewhere on the machine and on the web (WebFetch, WebSearch, a curl that only prints), design the approach, and then \
present it with the ExitPlanMode tool (the steps, the files to change, and how you will verify the result). \
Do not change anything until the user approves the plan. If you need a choice from the user first, ask it.";

/// USD per million tokens (settings `modelPricing` override).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pricing {
    pub input: f64,
    pub output: f64,
    pub cache_read: f64,
    pub cache_write: f64,
}

impl Pricing {
    fn cost(&self, u: &Usage) -> f64 {
        (u.input_tokens as f64 * self.input
            + u.output_tokens as f64 * self.output
            + u.cache_read_input_tokens as f64 * self.cache_read
            + u.cache_creation_input_tokens as f64 * self.cache_write)
            / 1_000_000.0
    }

    fn from_model(m: &ModelInfo) -> Self {
        Pricing {
            input: m.input_price,
            output: m.output_price,
            cache_read: m.cache_read_price,
            cache_write: m.cache_write_price(),
        }
    }
}

/// A wall-clock limit for the run (`--max-time`), counted from when it started.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TimeLimit {
    pub started: Instant,
    pub total: Duration,
}

impl TimeLimit {
    pub fn starting_now(total: Duration) -> Self {
        TimeLimit { started: Instant::now(), total }
    }

    pub fn remaining(&self) -> Duration {
        self.total.saturating_sub(self.started.elapsed())
    }
}

/// The note that ends a turn cut by `--max-time`.
const TIME_UP_MARKER: &str = "[The run reached its time limit (--max-time) and stopped here]";

/// A spawned task stopped when its owner goes (the `--max-time` watch of one turn).
struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// The smallest reply budget a request is sized down to; with less room than this, it goes as
/// it is, and a refusal for length compacts the conversation and tries again.
pub(crate) const MIN_REPLY: u32 = 4_096;

/// `modelUsage` fields that describe the model, not what was used: kept, never added up.
const MODEL_LIMIT_KEYS: &[&str] = &["contextWindow", "maxOutputTokens"];

/// Times a turn's request is sent again with half the reply budget, after refusals for length
/// whose prompt fits the window: 32,000 → 16,000 → 8,000 → 4,096, then the conversation is
/// compacted.
const MAX_REPLY_SHRINKS: u32 = 3;

/// The least a reply may think before the thinking time-box can stop it.
const TIME_BOX_FLOOR: Duration = Duration::from_secs(120);
/// The time-box's limit, in usual replies: a reply may think this many times as long as this
/// run's replies usually take.
const TIME_BOX_FACTOR: u32 = 3;

/// How many boxes of the finish check's reasoning box its answer may take after the box, within
/// the outer limit of an attempt ([`Engine::finish_check_boxes`]).
pub const CHECK_ANSWER_BOXES: u32 = 2;
/// Replies stopped by the time-box in a row, with no answer or action between them; past it, a
/// reply runs to its end.
const MAX_TIME_BOXES: u32 = 2;

/// Compactions one turn makes because the conversation no longer fits. More than one: a long
/// `-p` run is one turn, and it fills a small window again after each compaction. Each needs the
/// conversation to have grown since the last, so one that didn't make room isn't repeated.
const MAX_LENGTH_COMPACTIONS: u32 = 8;

/// A reply budget that fits the window: `cap`, but no more than what `window` has left after a
/// `prompt` of that many tokens, less a margin for the parts of the prompt that are estimated (a
/// fiftieth of the window, at least 1,024). Endpoints that count the requested output against the
/// window (vLLM, LiteLLM and gateways in front of them) refuse a request whose prompt and cap add
/// up to more than the window, even when the prompt alone fits: in 090446d, 7 summary calls asked
/// for 32,000 tokens on top of a 68,000-token prompt in a 100,000 window, and one run ended on it.
/// With room to spare (a large window, or a short conversation) this is `cap`, unchanged.
pub(crate) fn fit_reply(cap: u32, window: u64, prompt: u64) -> u32 {
    // A cap of nothing is no cap at all (a request for zero tokens is refused outright): it takes
    // the smallest usable reply, and then the window's room, as any other.
    let cap = if cap == 0 { MIN_REPLY } else { cap };
    let margin = (window / 50).max(1_024);
    let room = window.saturating_sub(prompt).saturating_sub(margin);
    let fitted = room.max(u64::from(cap.min(MIN_REPLY)));
    u32::try_from(fitted.min(u64::from(cap))).unwrap_or(cap)
}

/// Characters of the person's requests a compaction carries on: a tenth of the model's window
/// (at about four characters a token), at least 2,000. Sized from the window, so a large model
/// keeps every request whole and a small one keeps the task and the latest requests.
pub(crate) fn request_budget(window: u64) -> usize {
    (usize::try_from(window).unwrap_or(usize::MAX).saturating_mul(4) / 10).max(2_000)
}

/// "about 12 minutes", for time-limit notes.
/// Replies of a request between two clock notes, in a run without a time limit: the model's own
/// pace sets how often it speaks (every 10 replies, the reference CLI's task-list cadence).
const CLOCK_REPLIES: u32 = 10;

/// The clock's line on the model's pace: how many replies, and how long one takes on average.
fn pace_line(secs: &[f64], what: &str) -> Option<String> {
    if secs.is_empty() {
        return None;
    }
    let mean = secs.iter().sum::<f64>() / secs.len() as f64;
    Some(format!(
        "{what}: {}, {} each on average (your thinking and writing, without the tools).",
        secs.len(),
        clock_time(Duration::from_secs_f64(mean.round()))
    ))
}

/// The clock's line on replies that failed after running a while, and were sent again.
fn lost_line(secs: f64) -> Option<String> {
    (secs >= 1.0).then(|| {
        format!(
            "Replies that failed partway and were sent again took {} more.",
            clock_time(Duration::from_secs_f64(secs.round()))
        )
    })
}

/// The endpoint refused the reasoning sent back: a 400 or 422 that names the field
/// (`reasoning_content`) without asking for it. "Must be passed back", "missing" and "required"
/// say the opposite: DeepSeek's thinking mode refuses a tool loop that goes *without* it.
fn refuses_reasoning(e: &ApiError) -> bool {
    let ApiError::Http { status: 400 | 422, message, .. } = e else { return false };
    let m = message.to_lowercase();
    m.contains("reasoning_content") && !["must be", "missing", "required", "passed back"].iter().any(|w| m.contains(w))
}

/// A span as the clock says it: `45s`, `27m05s`.
fn clock_time(d: Duration) -> String {
    let s = d.as_secs();
    if s < 60 {
        format!("{s}s")
    } else {
        format!("{}m{:02}s", s / 60, s % 60)
    }
}

/// A count with thousands separated: `104,565`.
fn thousands(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

fn about(left: Duration) -> String {
    match left.as_secs() {
        s if s < 60 => "less than a minute".into(),
        s if s < 90 => "about a minute".into(),
        s => format!("about {} minutes", (s + 30) / 60),
    }
}

/// Unattended runs: how many times one turn is reminded of an announced next step, or of open todos.
const FINISH_REMINDERS: u32 = 2;

/// The longest a turn waits, before it ends, for commands that outlived their Bash timeout; and
/// how many times one turn waits.
const BACKGROUND_WAIT: Duration = Duration::from_secs(600);
const BACKGROUND_WAITS: u32 = 2;

/// The last line of a reply when it announces a next step instead of ending ("Let me check the
/// logs."), cut to 160 characters. "Let me know..." is an ending, not a step.
pub(crate) fn announced_next_step(text: &str) -> Option<String> {
    let last = text.trim().lines().rev().find(|l| !l.trim().is_empty())?.trim();
    let lower = last.to_lowercase().replace('\u{2019}', "'").replace(['*', '_', '`'], "");
    let lower = lower.trim_start_matches(|c: char| !c.is_alphanumeric());
    const STEPS: [&str; 10] = [
        "let me ",
        "let's ",
        "i'll ",
        "i will ",
        "i'm going to ",
        "i am going to ",
        "now i'll ",
        "now let me ",
        "next, i",
        "next i'll ",
    ];
    let step = STEPS.iter().any(|s| lower.starts_with(s)) && !lower.starts_with("let me know");
    (step || lower.ends_with(':')).then(|| last.chars().take(160).collect())
}

fn next_step_reminder(line: &str) -> String {
    format!(
        "<system-reminder>\nYour last message ends by announcing a next step (\"{line}\") but makes no tool call, so \
         the run would end here with that step undone. Do it now with a tool call. If the task is in fact complete, say \
         so and state what you verified.\n</system-reminder>"
    )
}

/// For a one-shot run that is not unattended ([`EngineConfig::one_shot`]).
fn one_shot_todo_reminder(open: &[String]) -> String {
    format!(
        "<system-reminder>\nThis run ends with your reply and takes no further input, and todo items are not \
         completed:\n{}\nFinish what you can now. If an item is blocked, needs an answer from the person, or no \
         longer applies, update the list with TodoWrite and say plainly what is left and why.\n</system-reminder>",
        open.iter().map(|t| format!("- {t}")).collect::<Vec<_>>().join("\n")
    )
}

/// Tasks of the list shown in the task-list reminder; the rest are counted.
const TODO_REMINDER_ITEMS: usize = 20;

/// The note as a conversation starts with the task list empty (`nudges.todoTracking`).
const TODO_EMPTY_NOTE: &str = "The task list (TodoWrite) is empty. If this work has several steps, create it now: \
     one task per step, the first one in progress. If it is a small task or a question, ignore this. This note is \
     for you: don't mention it to the person.";

/// The task-list reminder (`nudges.todoTracking`): TodoWrite unused for `replies` replies, with
/// the list as it stands (`todos`, one `- [status] task` line each).
fn todo_reminder_body(replies: u32, todos: &[String]) -> String {
    let mut text = format!(
        "The task list (TodoWrite) hasn't been updated in the last {replies} replies. If this work has several \
         steps, use it to track them: add what is left, mark what is done, and keep one task in progress. If the \
         list no longer matches the work, bring it up to date. If the work is simple, ignore this. This note is \
         for you: don't mention it to the person.\n"
    );
    if todos.is_empty() {
        text.push_str("The list is empty.");
    } else {
        text.push_str("The list as it stands:\n");
        text.push_str(&todos.iter().take(TODO_REMINDER_ITEMS).cloned().collect::<Vec<_>>().join("\n"));
        if todos.len() > TODO_REMINDER_ITEMS {
            text.push_str(&format!("\n… and {} more", todos.len() - TODO_REMINDER_ITEMS));
        }
    }
    text
}

fn todo_reminder(open: &[String]) -> String {
    format!(
        "<system-reminder>\nThe run is about to end with todo items not completed:\n{}\nFinish them now. If one no \
         longer applies, update the list with TodoWrite and say why.\n</system-reminder>",
        open.iter().map(|t| format!("- {t}")).collect::<Vec<_>>().join("\n")
    )
}

/// Unattended runs (GOALS pillar 2): the first wait before a failed model call is tried again.
const API_RETRY_FIRST_WAIT: Duration = Duration::from_secs(5);
/// The longest wait between two tries.
const API_RETRY_MAX_WAIT: Duration = kodact_api::MAX_RETRY_WAIT;
/// Rate limits waited out in a row before a fallback model, when one is set, takes the turn.
const FALLBACK_AFTER_THROTTLES: u32 = 3;
/// Without `--max-time`, how many times a failed call is tried again.
const API_RETRY_ATTEMPTS: u32 = 10;
/// With `--max-time`, the most tries, and the time kept after a wait for the model to wrap up.
const API_RETRY_MAX_ATTEMPTS: u32 = 30;
const API_RETRY_RESERVE: Duration = Duration::from_secs(60);
/// Retries of a `-p` run whose endpoint never answered and can't be reached.
const FIRST_CONTACT_RETRIES: u32 = 3;

/// The least time the last-stage time warning leaves: room for one check and the end of the run.
const FINAL_WARNING_FLOOR: Duration = Duration::from_secs(90);

/// Files the message after compaction lists by name; the rest are counted.
const FILES_LISTED: usize = 60;
/// Characters those paths may take, whatever their depth.
const FILES_CHARS: usize = 3_000;

#[derive(Debug, Clone)]
pub struct EngineConfig {
    /// KodAct's own nudges to the model: the verification reminder, the loop guard, the
    /// act, attempt, next-step and todo reminders, the budget and time wrap-up, and the
    /// background-command warning. Off, the model works on its own between tool results, and
    /// only what the person and the CLI did is told to it (plan mode, a mode switch, attached
    /// files, a subtask's result). On by default; `reminders: false` turns them off.
    pub reminders: bool,
    pub model: String,
    pub fallback_models: Vec<String>,
    /// Output cap per request (default 32,000, capped by the model).
    pub max_output_tokens: u32,
    pub effort: Option<String>,
    /// `None` = model default, `Some(0)` = off, `Some(n)` = on / budget.
    pub max_thinking_tokens: Option<u32>,
    pub max_turns: Option<u32>,
    pub max_budget_usd: Option<f64>,
    /// `--max-time`: the model is told the limit and warned near the end; the host enforces it.
    pub time_limit: Option<TimeLimit>,
    /// `--autonomous`: nobody answers; a turn that ends without any tool call gets one
    /// reminder to make a real attempt first, and a model call that fails for a reason that
    /// passes (rate limit, overload, server error, lost connection) is tried again.
    pub autonomous: bool,
    /// The first wait before such a retry; each next one doubles, up to a minute.
    pub api_retry_wait: Duration,
    /// The least a reply may think before the thinking time-box (`nudges.thinkingTimeBox`) can
    /// stop it (2 minutes; tests set it lower).
    pub time_box_floor: Duration,
    /// `carryReasoning`: where the endpoint drops the model's reasoning between requests (chat
    /// completions), every reply's reasoning still in the conversation goes back with each
    /// request, as DeepSeek's thinking mode asks when tools are used.
    pub carry_reasoning: bool,
    /// `--json-schema`: structured output for the final answer.
    pub json_schema: Option<Value>,
    pub pricing: HashMap<String, Pricing>,
    /// Text prepended (as a system reminder) to the first user message of a new session.
    pub initial_context: Option<String>,
    pub metadata_user_id: Option<String>,
    /// Context window used for compaction thresholds (`--autocompact`); default: the model's window.
    pub autocompact_window: Option<u64>,
    /// Summarize automatically when the window is nearly full (contract C9).
    pub auto_compact: bool,
    /// Write that summary ahead, in the background, and hold it until compaction is due
    /// (`compaction.background`, off until measured): see `crate::held`.
    pub background_summary: bool,
    /// Keep the most recent complete steps word for word after an automatic compaction, up to a
    /// tenth of the window, instead of only the summary (`compaction.keepRecent`, off until
    /// measured). The summary still covers them.
    pub keep_recent: bool,
    /// The model that writes compaction summaries (`compaction.model`); `None` uses the session's
    /// model. A reasoning model can spend a summary's whole reply budget reasoning and write
    /// nothing, and an endpoint may not let its level be turned down: another model can write
    /// the summary instead. One it can't write (cut off, refused, unreachable) is written by the
    /// session's model, as without the setting.
    pub summary_model: Option<String>,
    /// Runs as a sub-agent: SubagentStop instead of Stop, no session hooks.
    pub is_subagent: bool,
    /// The verification loop; `None` turns it off. Never runs in sub-agents.
    pub verify: Option<crate::verify::VerifyConfig>,
    /// Unattended: a Finish that claims `verified` is checked by a separate request that reads
    /// the conversation as evidence ([`crate::judge`]), once a turn while time is left, and a
    /// "not met" sends the model back with the reason (`verification.finishCheck`). Off by
    /// default here; the CLI turns it on for unattended runs.
    pub finish_check: bool,
    /// The model that checks (`goalCheckModel`); `None` uses the session's model.
    pub check_model: Option<String>,
    /// Tell the model, with an edit's result, when the file it wrote no longer parses
    /// (`verification.syntaxCheck`, on with the verification loop). Sub-agents keep it.
    pub edit_diagnostics: bool,
    /// Ask a language server for the errors after an edit (`verification.languageServer`, off
    /// by default): types, imports and broken callers, which the parse check can't see. Only
    /// the main agent asks; `None` is off.
    pub language_servers: Option<crate::lsp::LspConfig>,
    /// Run the edited file through its formatter when it was formatted before the edit
    /// (`verification.format`, off by default); `None` is off.
    pub formatters: Option<crate::format::FormatConfig>,
    /// The run ends with this turn and takes no further input (`-p` with its prompt given up
    /// front): a turn about to end with todo items open is sent back once, since a script gets
    /// what the turn left. Not for a session with a person or a host at the other end, where
    /// stopping to ask is right.
    pub one_shot: bool,
    /// The reply cap is KodAct's to choose: the user didn't set one (`KODACT_MAX_OUTPUT_TOKENS`).
    /// It then follows a reply limit stated for the model (by `modelLimits` or the endpoint),
    /// and after a `max_tokens` stop rises to [`ESCALATED_OUTPUT_TOKENS`] for the rest of the turn.
    pub escalate_output: bool,
    /// Start in fast mode (`fastMode` setting).
    pub fast: bool,
    /// Nudges (`nudges` in settings, `KODACT_NUDGES`): each off until measured, and all off
    /// with `reminders`. Never in sub-agents.
    pub nudges: crate::nudges::NudgeConfig,
}

/// How long the compaction check waits for the endpoint to count a request's tokens.
const COUNT_WAIT: Duration = Duration::from_secs(5);

/// The output cap after a `max_tokens` stop (capped by the model).
pub const ESCALATED_OUTPUT_TOKENS: u32 = 64_000;
/// Times one turn may continue a reply cut off by `max_tokens`.
const MAX_CONTINUATIONS: u32 = 3;
/// Reasoning-only cut-offs in a row, with no tool call between them, that get [`ACT_PROMPT`]. A
/// tool call resets the count; past it the model is not making progress and the turn may end.
/// Times a `--json-schema` reply that doesn't fit is sent back before the run fails.
const MAX_SCHEMA_RETRIES: u32 = 2;
const MAX_REASONING_CUTOFFS: u32 = 3;
const CONTINUE_PROMPT: &str = "<system-reminder>\nYour reply was cut off by the output token limit. Continue \
                               exactly where it stopped: no apology, no recap, and do not repeat what you already \
                               wrote.\n</system-reminder>";
/// For a reply cut off while it was all reasoning (no text, no tool call). Asking it to "continue
/// exactly" only starts another reasoning pass up to the same limit; on a hard task that repeats
/// until the run ends with nothing done. This asks it to act on what it has instead.
const ACT_PROMPT: &str = "<system-reminder>\nYour reply reached the output token limit while you were still \
                          reasoning, before you answered or took any action. Do not restart the analysis. Act on \
                          what you have now: take the next concrete step (run a command, make an edit, or give your \
                          answer), then continue from its result. If you were drafting code or text, write it to its \
                          file now, in parts if it is long, instead of drafting it again.\n</system-reminder>";
/// What happened, as the two reminders above and below say it.
const ACT_CUTOFF: &str = "Your reply reached the output token limit while you were still reasoning, before you \
                          answered or took any action.";
const EMPTY_REPLY: &str = "Your reply ended without an answer or an action: it had no text and no tool call.";
/// For a reply that ended normally with no text and no tool call (only reasoning, or nothing).
/// Taken as the end of the turn, it leaves the work undone and the person with an empty answer:
/// seen ending unattended runs that had only started (06eba3b, ce92502).
const EMPTY_REPLY_PROMPT: &str = "<system-reminder>\nYour reply ended without an answer or an action: it had \
                                  no text and no tool call. Do not restart the analysis. Act on what you have now: \
                                  take the next concrete step (run a command, make an edit, or give your answer), \
                                  then continue from its result.\n</system-reminder>";

/// Added to the second summary attempt when the first returned no summary.
/// What an unattended turn is told about the commands still running in the background (`list`).
/// `ports_isolated`: the sandbox gives each command a network of its own, so detaching a server
/// inside it leaves a server nothing outside can reach; the way out is to start it unsandboxed.
pub(crate) fn background_text(list: &str, ports_isolated: bool) -> String {
    let how = if ports_isolated {
        "stop it with KillShell and start it again outside the sandbox and detached from the session, for example \
         `nohup <command> > /tmp/<name>.log 2>&1 &` with `dangerouslyDisableSandbox: true` (that asks for approval), \
         then check that it answers, with `dangerouslyDisableSandbox: true` as well. Shell commands here run in a \
         sandbox without network access: a server started inside it can't be reached from outside that command, \
         detached or not. If the approval is refused, say in your final message that the server could not be left \
         reachable and give the command that starts it"
    } else {
        "stop it with KillShell and start it again detached from the session, for example \
         `nohup <command> > /tmp/<name>.log 2>&1 &`, then check that it answers"
    };
    format!(
        "<system-reminder>\nStill running in the background: {list}. Background commands are stopped when the \
         session ends, which in an unattended run is right after you finish. If one of them must keep running \
         after that (a server or service the task needs), {how}. If none needs to keep running, \
         finish.\n</system-reminder>"
    )
}

const SUMMARY_RETRY: &str = "Your previous attempt returned no summary. Write the summary now, from what you \
                             already know; do not analyze further.";

/// The error of a turn that ended with no answer (its last replies were all reasoning).
const NO_ANSWER: &str = "The model stopped without an answer: its last replies had only reasoning, with no \
                         text and no tool call.";

/// What `compact_inner` returns when the model's reply held no summary.
const EMPTY_SUMMARY: &str = "the model returned an empty summary";

impl Default for EngineConfig {
    fn default() -> Self {
        EngineConfig {
            reminders: true,
            model: kodact_api::models::DEFAULT_MODEL.into(),
            fallback_models: vec![],
            max_output_tokens: 32_000,
            effort: None,
            max_thinking_tokens: None,
            max_turns: None,
            max_budget_usd: None,
            time_limit: None,
            autonomous: false,
            api_retry_wait: API_RETRY_FIRST_WAIT,
            time_box_floor: TIME_BOX_FLOOR,
            carry_reasoning: false,
            json_schema: None,
            pricing: HashMap::new(),
            initial_context: None,
            metadata_user_id: None,
            autocompact_window: None,
            auto_compact: true,
            background_summary: false,
            keep_recent: false,
            summary_model: None,
            is_subagent: false,
            verify: None,
            finish_check: false,
            check_model: None,
            edit_diagnostics: false,
            language_servers: None,
            formatters: None,
            one_shot: false,
            escalate_output: true,
            fast: false,
            nudges: Default::default(),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    #[error(
        "--max-budget-usd needs pricing for model {0}, which KodAct does not know. Add it under \"modelPricing\" in settings (input/output/cacheRead/cacheWrite USD per million tokens) or remove the budget."
    )]
    UnknownPricing(String),
}

/// The beta flag fast mode needs.
/// Sent once per turn when an unattended run ends without having used a tool (`--autonomous`).
const ATTEMPT_REMINDER: &str = "<system-reminder>\nThis run is unattended, and you are about to finish \
without having used any tool. Make a real attempt first: look at the environment, try an approach, run it and \
fix what fails. Difficulty is not a reason to stop: start with the smallest piece that works and build from \
there. Only conclude that the task can't be done after trying. If you declined for safety or policy reasons, \
keep your answer as it is.\n</system-reminder>";

pub const FAST_MODE_BETA: &str = "fast-mode-2026-02-01";
/// Fast mode's price over the model's standard rates (input and output alike).
pub const FAST_PRICE_MULTIPLIER: f64 = 2.0;

/// Settings a host may change while the engine runs.
#[derive(Debug, Clone)]
pub struct Runtime {
    pub model: String,
    pub max_thinking_tokens: Option<u32>,
    pub effort: Option<String>,
    /// Fast mode (`/fast`): faster output at a higher price, where the model supports it.
    pub fast: bool,
}

/// A cloneable handle for controlling a running engine (interrupt, mode, model).
#[derive(Clone)]
pub struct EngineHandle {
    /// Where notices go (a command running beside the turn tells the person something now).
    sink: Arc<dyn EventSink>,
    /// The session's provider, to tell whether a model shorthand can be served.
    provider: Arc<dyn Provider>,
    /// The models the session's endpoints list, once the listing came (`set_known_models`).
    known_models: Arc<RwLock<Vec<String>>>,
    cancel: Arc<Mutex<CancellationToken>>,
    pub permissions: Arc<RwLock<PermEngine>>,
    pub runtime: Arc<RwLock<Runtime>>,
    transcript: Arc<Transcript>,
    /// The engine's state as last published, replaced whole (C17, immediate commands).
    snapshot: Arc<RwLock<Arc<EngineSnapshot>>>,
    /// Task agents running in this engine's turn, by their Task call's `tool_use_id`:
    /// a host stops one, or all, without ending the turn (`stop_task`).
    agents: Arc<Mutex<HashMap<String, (u64, CancellationToken)>>>,
    /// Messages a host sent while the turn ran (a user line with `priority: "next"`): the
    /// model gets them at its next step, between tool calls, as Claude Code does.
    steers: Arc<Mutex<Vec<Steer>>>,
    /// The host's id for the next prompt (the `uuid` of its user line): the prompt is stored
    /// and echoed under it, as Claude Code does, so the host knows its own message.
    prompt_uuid: Arc<Mutex<Option<String>>>,
    /// A turn is running: a steered message can still reach it.
    turn_running: Arc<std::sync::atomic::AtomicBool>,
    /// The model and effort to go back to when the turn ends, while a skill's
    /// `model`/`effort` holds for it.
    turn_restore: Arc<Mutex<Option<ModelAndEffort>>>,
    /// Skills loaded in this conversation (name, text), oldest first: re-attached after compaction.
    skills_loaded: Arc<Mutex<Vec<(String, String)>>>,
}

/// A model and its effort, as a turn found them.
type ModelAndEffort = (String, Option<String>);

/// After compaction, each loaded skill keeps at most this much of its text, and all of them together this much
/// (the reference CLI's 5,000 and 25,000 tokens, at about four characters a token).
const SKILL_REATTACH_CHARS: usize = 20_000;
const SKILLS_REATTACH_CHARS: usize = 100_000;

/// What the model is told about a message sent while it works. More work is added to the
/// task list and done after the current step, so neither the new request nor the work in
/// hand is dropped; a correction or a stop applies at once.
pub const STEER_REMINDER: &str = "<system-reminder>\nThe user sent the message below while you were working. \
    If it corrects, redirects or stops the current work, follow it now. If it asks for more work, \
    add it to your task list (TodoWrite), finish the step you are on, then do it: do not drop \
    what you were doing, and do not forget the new request. If it is a question, answer it \
    briefly and carry on.\n</system-reminder>";

/// Whether `s` is a uuid in its usual text form (8-4-4-4-12 hex digits).
fn is_uuid(s: &str) -> bool {
    s.len() == 36
        && s.char_indices().all(|(i, c)| if matches!(i, 8 | 13 | 18 | 23) { c == '-' } else { c.is_ascii_hexdigit() })
}

/// A message sent while a turn runs, waiting for the model's next step.
#[derive(Clone, Debug)]
pub struct Steer {
    /// The host's id for it, echoed when it is delivered (`PromptAccepted`).
    pub uuid: String,
    pub content: MessageContent,
}

/// A running Task agent's place in [`EngineHandle`]'s registry; dropping it removes the entry.
pub struct AgentRegistration {
    agents: Arc<Mutex<HashMap<String, (u64, CancellationToken)>>>,
    id: String,
    serial: u64,
    token: CancellationToken,
}

impl AgentRegistration {
    /// Cancelled when the user stops this agent ([`EngineHandle::stop_agent`] or `stop_agents`).
    pub fn token(&self) -> CancellationToken {
        self.token.clone()
    }
}

impl Drop for AgentRegistration {
    fn drop(&mut self) {
        let mut agents = self.agents.lock().unwrap_or_else(|e| e.into_inner());
        // A later registration under the same id is not this one's to remove.
        if agents.get(&self.id).is_some_and(|(serial, _)| *serial == self.serial) {
            agents.remove(&self.id);
        }
    }
}

impl EngineHandle {
    /// Show the person a notice now.
    pub fn notice(&self, level: NoticeLevel, text: impl Into<String>) {
        self.sink.emit(EngineEvent::Notice { level, text: text.into() });
    }

    /// Register a running Task agent under its Task call's `tool_use_id`. The returned
    /// token fires when the user stops it; the entry goes when the registration drops.
    pub fn register_agent(&self, id: &str) -> AgentRegistration {
        static SERIAL: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let serial = SERIAL.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let token = CancellationToken::new();
        self.agents.lock().unwrap().insert(id.to_string(), (serial, token.clone()));
        AgentRegistration { agents: self.agents.clone(), id: id.to_string(), serial, token }
    }

    /// Stop one running Task agent; the turn goes on. False when no agent runs under `id`.
    pub fn stop_agent(&self, id: &str) -> bool {
        match self.agents.lock().unwrap().get(id) {
            Some((_, t)) => {
                t.cancel();
                true
            }
            None => false,
        }
    }

    /// Stop every running Task agent; the turn goes on. Returns how many were running.
    pub fn stop_agents(&self) -> usize {
        let agents = self.agents.lock().unwrap();
        agents.values().for_each(|(_, t)| t.cancel());
        agents.len()
    }

    /// The `tool_use_id`s of the Task agents running now.
    pub fn running_agents(&self) -> Vec<String> {
        let mut ids: Vec<String> = self.agents.lock().unwrap().keys().cloned().collect();
        ids.sort();
        ids
    }

    /// Queue a message for the running turn's next step. False when no turn runs:
    /// the host sends it as a turn of its own instead.
    pub fn steer(&self, steer: Steer) -> bool {
        let mut steers = self.steers.lock().unwrap();
        if !self.turn_running() {
            return false;
        }
        steers.push(steer);
        true
    }

    /// The host's id for the next prompt, or `None` to forget one no turn took.
    pub fn set_prompt_uuid(&self, uuid: Option<String>) {
        *self.prompt_uuid.lock().unwrap() = uuid;
    }

    fn take_prompt_uuid(&self) -> Option<String> {
        self.prompt_uuid.lock().unwrap().take()
    }

    /// Take back a message not yet delivered. False when it was (or never was queued).
    pub fn cancel_steer(&self, uuid: &str) -> bool {
        let mut steers = self.steers.lock().unwrap();
        let before = steers.len();
        steers.retain(|s| s.uuid != uuid);
        steers.len() != before
    }

    /// The messages waiting, in the order sent; the queue is left empty.
    pub fn take_steers(&self) -> Vec<Steer> {
        std::mem::take(&mut *self.steers.lock().unwrap())
    }

    pub fn turn_running(&self) -> bool {
        self.turn_running.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Whether a turn runs; set by the turn itself and cleared by its host loop, which
    /// then takes what is left ([`EngineHandle::take_steers`]) as the next turn.
    pub fn set_turn_running(&self, on: bool) {
        // Under the queue's lock, so a message is either queued before this or refused.
        let _steers = self.steers.lock().unwrap();
        self.turn_running.store(on, std::sync::atomic::Ordering::SeqCst);
    }

    /// Interrupt the running turn (contract C3).
    pub fn interrupt(&self) {
        self.cancel.lock().unwrap().cancel();
    }

    /// Start interruptible work outside a turn (a `!command`): Ctrl-C and a
    /// host's `interrupt` cancel the returned token until the next turn starts.
    pub fn new_token(&self) -> CancellationToken {
        let t = CancellationToken::new();
        *self.cancel.lock().unwrap() = t.clone();
        t
    }

    /// The current turn's token. [`EngineHandle::interrupt`] cancels it until the
    /// next turn starts, so work between turns (a goal check) can watch it too.
    pub fn turn_token(&self) -> CancellationToken {
        self.cancel.lock().unwrap().clone()
    }

    pub fn set_permission_mode(&self, mode: kodact_permissions::PermissionMode) {
        self.permissions.write().unwrap().mode = mode;
        self.transcript.append_system("permission_mode", json!({"mode": mode.as_str()}));
    }

    pub fn set_model(&self, model: &str) {
        self.runtime.write().unwrap().model = kodact_api::resolve_model(model);
    }

    pub fn set_max_thinking_tokens(&self, n: Option<u32>) {
        self.runtime.write().unwrap().max_thinking_tokens = n;
    }

    pub fn set_effort(&self, effort: Option<String>) {
        self.runtime.write().unwrap().effort = effort;
    }

    /// The models the session's endpoints list (empty until the listing came).
    pub fn known_models(&self) -> Vec<String> {
        self.known_models.read().unwrap().clone()
    }

    pub fn set_known_models(&self, ids: Vec<String>) {
        *self.known_models.write().unwrap() = ids;
    }

    /// The model id `name` runs as here ([`kodact_api::usable_model`]): `Err` with why for a
    /// Claude shorthand no endpoint of the session serves.
    pub fn usable_model(&self, name: &str) -> Result<String, String> {
        kodact_api::usable_model(&self.provider, name, &self.known_models.read().unwrap())
    }

    /// Run the rest of this turn on `model` and/or at `effort` (a skill's
    /// frontmatter); both go back to what they were when the turn ends. A Claude shorthand
    /// no endpoint serves leaves the model as it is: `Some(why)`.
    pub fn override_for_turn(&self, model: Option<&str>, effort: Option<&str>) -> Option<String> {
        if model.is_none() && effort.is_none() {
            return None;
        }
        let usable = model.map(|m| self.usable_model(m));
        let mut rt = self.runtime.write().unwrap();
        self.turn_restore.lock().unwrap().get_or_insert_with(|| (rt.model.clone(), rt.effort.clone()));
        let mut kept = None;
        match usable {
            Some(Ok(id)) => rt.model = id,
            Some(Err(why)) => kept = Some(format!("{why}, so it runs on {}", rt.model)),
            None => {}
        }
        if let Some(e) = effort {
            rt.effort = Some(e.to_string());
        }
        kept
    }

    /// A skill was loaded with `text`: remembered, so compaction can put it back.
    pub fn record_skill(&self, name: &str, text: &str) {
        let mut list = self.skills_loaded.lock().unwrap();
        list.retain(|(n, _)| n != name);
        list.push((name.to_string(), text.to_string()));
    }

    /// The loaded skills, most recent first, within the re-attach limits: for the
    /// message that starts a compacted conversation.
    pub fn skills_context(&self) -> Option<String> {
        let list = self.skills_loaded.lock().unwrap();
        let mut out = String::new();
        for (name, text) in list.iter().rev() {
            let room = SKILLS_REATTACH_CHARS.saturating_sub(out.len());
            if room < 200 {
                break;
            }
            let body = kodact_tools::truncate_middle(text, SKILL_REATTACH_CHARS.min(room));
            out.push_str(&format!("\n\n### The {name} skill\n\n{body}"));
        }
        (!out.is_empty()).then(|| {
            format!(
                "Skills loaded earlier in this conversation, attached again after it was compacted; they still \
                 apply:{out}"
            )
        })
    }

    /// `/clear`: the loaded skills are forgotten with the conversation.
    pub fn forget_skills(&self) {
        self.skills_loaded.lock().unwrap().clear();
    }

    /// The turn ended: a skill's grants, removed tools, model and effort go.
    pub fn end_turn_overrides(&self) {
        self.permissions.write().unwrap().clear_turn();
        if let Some((model, effort)) = self.turn_restore.lock().unwrap().take() {
            let mut rt = self.runtime.write().unwrap();
            rt.model = model;
            rt.effort = effort;
        }
    }

    pub fn set_fast(&self, on: bool) {
        self.runtime.write().unwrap().fast = on;
    }

    pub fn runtime(&self) -> Runtime {
        self.runtime.read().unwrap().clone()
    }

    pub fn model(&self) -> String {
        self.runtime.read().unwrap().model.clone()
    }

    /// The engine's state as last published ([`Engine::publish`]). The lock is held only to
    /// clone the `Arc`.
    pub fn snapshot(&self) -> Arc<EngineSnapshot> {
        self.snapshot.read().unwrap().clone()
    }
}

/// The parts an engine is assembled from (built by `kodact-core`).
pub struct EngineParts {
    pub provider: Arc<dyn Provider>,
    pub tools: ToolRegistry,
    pub tool_ctx: ToolContext,
    pub permissions: PermEngine,
    pub hooks: HookRunner,
    pub prompter: Arc<dyn PermissionPrompter>,
    pub sink: Arc<dyn EventSink>,
    pub transcript: Arc<Transcript>,
    pub history: Arc<FileHistory>,
    pub system: Vec<SystemBlock>,
}

/// Persists an accepted `PermissionUpdate` (SDK shape) to settings.
pub type PermissionUpdateHandler = Box<dyn Fn(&Value) + Send + Sync>;

/// State shared with concurrently running tool pipelines.
pub(crate) struct Shared {
    pub provider: Arc<dyn Provider>,
    pub tools: ToolRegistry,
    pub tool_ctx: ToolContext,
    pub permissions: Arc<RwLock<PermEngine>>,
    pub hooks: HookRunner,
    pub prompter: Arc<dyn PermissionPrompter>,
    /// Serializes permission prompts (contract C2).
    pub prompt_lock: Arc<tokio::sync::Mutex<()>>,
    pub sink: Arc<dyn EventSink>,
    pub transcript: Arc<Transcript>,
    pub history: Arc<FileHistory>,
    /// Persists accepted permission updates (`updatedPermissions`) to settings.
    pub on_permission_update: Mutex<Option<PermissionUpdateHandler>>,
    /// Injection notes already given (tool and source), so the same file or
    /// page isn't flagged again on every read.
    pub injection_noted: Mutex<HashSet<String>>,
}

/// Conversation state that persists across turns.
#[derive(Debug, Default, Clone)]
pub struct TurnState {
    pub messages: Vec<Message>,
    /// Transcript uuid of each message (same index as `messages`).
    pub uuids: Vec<String>,
    /// Uuids of synthetic user messages (reminders, interrupt markers, summaries).
    pub meta: HashSet<String>,
    pub microcompacted: HashSet<String>,
    pub total_usage: Usage,
    pub total_cost_usd: f64,
    pub model_usage: Map<String, Value>,
    /// The context size the last response reported (0: the server reports none).
    pub context_tokens: u64,
    /// How many of `messages` `context_tokens` covers; later ones are estimated.
    pub counted: usize,
    /// Models used without a known price (their cost counts as 0).
    pub unpriced: std::collections::BTreeSet<String>,
    /// The model the conversation's thinking blocks came from. Another
    /// model (or another provider) can't verify their signatures, so they
    /// are dropped when the model changes; the words and tool calls stay.
    pub thinking_model: Option<String>,
    /// The fingerprint of what preceded each signed thinking block when the model wrote it,
    /// keyed by [`crate::prefix::thinking_key`]: a block whose history has changed since is
    /// left out of requests.
    pub thinking_prefixes: HashMap<String, String>,
}

/// Outcome of one [`Engine::submit`].
#[derive(Debug, Clone)]
pub struct TurnResult {
    pub subtype: ResultSubtype,
    pub is_error: bool,
    pub result: Option<String>,
    pub stop_reason: Option<String>,
    pub num_turns: u32,
    pub duration_ms: u64,
    pub duration_api_ms: u64,
    pub usage: Usage,
    pub total_cost_usd: f64,
    pub model_usage: Map<String, Value>,
    pub permission_denials: Vec<PermissionDenial>,
    /// A call that would have changed something (its tool isn't read-only for that input) was
    /// denied, and no such call ran: the turn changed nothing it set out to change. A denied read,
    /// or a denial beside a change that went through (a file, a command, an MCP tool), leaves it
    /// false.
    pub change_denied: bool,
    pub errors: Vec<String>,
    pub structured_output: Option<Value>,
    /// The user's prompt was blocked by a UserPromptSubmit hook (shown to the user, not the model).
    pub prompt_blocked: Option<String>,
    /// The turn failed in a way the next turn would too: credentials, billing,
    /// a missing model, or a conversation too long even after compaction.
    pub fatal: bool,
    /// The endpoint refused the credentials (401/403) or none were set: print
    /// mode exits with the configuration status.
    pub auth_failed: bool,
    /// Tool calls the model made in this turn.
    pub tool_calls: u32,
    /// Where the turn's changes stand: checked, failed, or not run (`None` with the
    /// verification loop off).
    pub verification: Option<crate::verify::Verified>,
    /// How an unattended run ended with the Finish tool: `{"summary", "verified"}`, the model's
    /// claim, beside what KodAct observed (`verification`).
    pub finish: Option<Value>,
    /// The files the request asks to be made (those it names that were absent when the turn
    /// started) that don't exist when it ends: the result's `verification.missing`. Which files
    /// a request asks for is read from its words, a guess. Empty with the verification loop
    /// off.
    pub missing: Vec<String>,
    /// `missing`, each with where it was looked for (`index.html (looked for at
    /// /app/index.html)`): what the finish check is told, so a name given without its folder
    /// says which one was meant.
    pub missing_described: Vec<String>,
    /// The files the request states a size limit for that are over it when the turn ends: the
    /// result's `verification.over_limit`. Told to the caller whatever the nudges, as `missing`
    /// is: the model is told only with `nudges.constraints`. Empty with the verification loop
    /// off.
    pub over_limit: Vec<crate::named::OverLimit>,
}

pub struct Engine {
    pub cfg: EngineConfig,
    pub(crate) shared: Arc<Shared>,
    pub state: TurnState,
    handle: EngineHandle,
    system: Vec<SystemBlock>,
    session_started: bool,
    /// Where EnterWorktree / ExitWorktree asked the session to move (the driver moves it).
    pending_move: Option<std::path::PathBuf>,
    /// Memory and environment context, re-attached after compaction.
    session_context: Option<String>,
    /// The person's requests from the parts of the conversation compaction replaced, oldest
    /// first: each later compaction carries them on, word for word.
    carried_requests: Vec<String>,
    /// The run reached its `--max-time` limit: the turn that was cut ends as the limit, not as
    /// an interruption.
    time_up: Arc<std::sync::atomic::AtomicBool>,
    verify: crate::verify::Tracker,
    guard: crate::stuck::LoopGuard,
    /// What this turn's request names: its files and commands.
    named: crate::named::Named,
    /// The named files on disk, watched for progress.
    watched: crate::named::Watched,
    /// The prefix hash of the last request sent: the reply that comes back was written on it.
    last_sent: Mutex<Option<crate::prefix::PrefixHash>>,
    /// The shell-edit suggestion was given this turn.
    shell_edit_told: bool,
    /// Replies since the last TodoWrite call, and since the last task-list reminder
    /// (`nudges.todoTracking`): every reply, counted across turns, as the reference CLI counts them.
    todo_steps: (u32, u32),
    /// Tenths of the time limit the clock (`nudges.clock`) has told so far.
    clock_told: u32,
    /// Without a time limit: how many times the clock has spoken in this request.
    clock_turn_told: u32,
    /// Where this request started in `reply_secs` and `lost_reply_secs`, for the clock.
    clock_turn_marks: (usize, f64),
    /// Models whose endpoint refused their reasoning sent back (`carryReasoning`): their requests
    /// go without it for the rest of the session.
    carry_refused: HashSet<String>,
    /// The last request carried reasoning: a refusal of it is told from others.
    last_carried: std::sync::atomic::AtomicBool,
    /// Seconds of model calls that failed after they had run a while (a stream that broke
    /// mid-reply), sent again: time the clock counts apart from the replies.
    lost_reply_secs: f64,
    /// The reasoning a reply had streamed when its stream broke, and how long it had run: handed
    /// back with the request sent again, so the retry goes on from it instead of starting over.
    broken_reasoning: Mutex<Option<(String, Duration)>>,
    /// Shell commands run this turn, for the constraint report.
    ran_commands: Vec<String>,
    /// The constraint report was given this turn.
    constraints_told: bool,
    /// Packages installed with no version this run (`nudges.unpinnedInstalls`), and whether
    /// each was told.
    unpinned: Vec<(crate::installs::Unpinned, bool)>,
    /// The latest version that passed a check, saved with the Checkpoint tool
    /// (`nudges.passingSnapshots`): its checkpoint label, the check, and the file writes then.
    passing: Option<(String, String, usize)>,
    /// The model was told this turn where the passing version is.
    passing_told: bool,
    /// A Finish that listed requirements it didn't show met was answered with them this turn.
    unmet_told: bool,
    /// An unattended reply that ended without Finish was sent back for it this turn.
    finish_asked: bool,
    /// A Finish was checked by the separate check this turn.
    finish_checked: bool,
    /// The answer's claims of commands that never ran were told, this turn (field test M3).
    claims_told: bool,
    /// A reply of this session carried reasoning: its summaries are asked for directly, without
    /// the written analysis pass (`kodact_compact::summary_instruction_for`).
    reasoning_seen: bool,
    /// This turn's request, as the person sent it: what the Finish check judges against.
    turn_request: String,
    /// The limits this turn's request states (`nudges.limitVerdicts`, `nudges.staleDeliverables`).
    limits: crate::limits::Limits,
    /// A measurement that met every limit for its row, with the files the request asks for
    /// unchanged since: (step, command, line, row).
    unsaved: Option<(u32, String, String, Option<String>)>,
    /// Stale-deliverable notes given this turn, and whether the end-of-turn one was.
    stale_told: u32,
    stale_end_told: bool,
    /// Size-limit notes given this turn, per file (`nudges.constraints`).
    size_told: HashMap<String, u32>,
    /// The session's language servers, started on first use ([`EngineConfig::language_servers`]).
    lsp: Option<Arc<crate::lsp::Manager>>,
    /// This turn's raised output cap, after a `max_tokens` stop.
    output_cap: Option<u32>,
    /// The reasoning of the last summary attempt that reached the output cap before it wrote a
    /// summary: the next attempt summarizes from it ([`Self::summary_notes`]).
    cut_summary: Option<String>,
    /// The most reply a request asks for after a refusal for length whose prompt fit the window
    /// (`shrink_reply`); cleared when the turn starts and when a compaction makes room.
    reply_shrink: Option<u32>,
    /// A summary written ahead of compaction (`background_summary`).
    held: Option<crate::held::HeldSummary>,
    /// Background summaries that failed since the last compaction; at two, none is started
    /// again until the next one.
    held_failures: u32,
    /// A lone Finish call in the reply being handled (unattended runs): its claim, kept if the
    /// reply ends the run.
    pending_finish: Option<Value>,
    /// The conversation's size at the last compaction check, and the most it has grown by
    /// between two checks: how far ahead a held summary starts (`crate::held::lead`).
    last_checked: u64,
    largest_step: u64,
    /// The reasoning level of this turn's requests, when it adapts (`nudges.adaptiveEffort`).
    effort_loop: Option<crate::effort_loop::EffortLoop>,
    /// Tokens the last reply spent thinking, for judging its step once its tools have run.
    last_thought: u64,
    /// How long this session's complete replies took, latest last: the run's own pace.
    reply_secs: Vec<f64>,
    /// After `/clear`: attach the memory context to the next prompt again.
    reattach_context: bool,
    /// Notes for the model, attached to the next prompt (`/add-dir`, ...).
    reminders: Vec<String>,
    /// SessionStart's `source`: startup, resume or clear.
    start_source: String,
    /// The last prompt went out in plan mode: when the mode changes, the
    /// model is told plan mode is over.
    planning: bool,
    /// The permission mode active when the last model request was built.
    last_mode: String,
}

/// A person's prompt in the conversation: a point `/rewind` can go back to.
#[derive(Debug, Clone, PartialEq)]
pub struct PromptPoint {
    /// Index in `TurnState::messages`.
    pub index: usize,
    /// Transcript uuid (the file-history turn id).
    pub uuid: String,
    pub text: String,
    /// Files changed at or after this prompt.
    pub changed_files: Vec<std::path::PathBuf>,
}

/// What a compaction did.
#[derive(Debug, Clone, PartialEq)]
pub struct CompactInfo {
    pub trigger: String,
    pub pre_tokens: u64,
    pub summary: String,
}

/// Per-turn accounting.
#[derive(Default)]
pub(crate) struct TurnAcc {
    pub api_calls: u32,
    pub tool_calls: u32,
    pub api_ms: u64,
    pub usage: Usage,
    pub denials: Vec<PermissionDenial>,
    /// Calls that could change something (not read-only) and ran without error.
    pub changes_ran: u32,
    pub errors: Vec<String>,
    pub stop: Option<String>,
    /// Reports sub-agents finished in this turn, by their task's description: a turn cut short
    /// (the time limit, an interrupt) still returns them.
    pub reports: Vec<(String, String)>,
}

enum StreamOutcome {
    Done(ApiMessage),
    Interrupted(Option<ApiMessage>),
    Failed(ApiError),
    /// The reply was stopped while it streamed: it was one passage repeated ([`crate::repeat`]).
    Repeating(crate::repeat::Repeating),
    /// The reply was stopped while it was still all thinking, past the time-box.
    TimeBoxed(TimeBoxed),
}

/// A reply the time-box stopped: what it had reasoned, and how its time went, so neither the
/// person nor the model blames reasoning for an endpoint that sent nothing.
struct TimeBoxed {
    reasoning: String,
    /// From the request to the stop.
    took: Duration,
    /// From the first reasoning to the last that arrived.
    reasoned: Duration,
    /// Since the last event the endpoint sent (or the request, if none came).
    silent: Duration,
}

impl TimeBoxed {
    /// What the person reads: how long nothing came, and how much of it was reasoning.
    fn notice(&self) -> String {
        let secs = self.took.as_secs();
        let silent = self.silent.as_secs();
        if self.reasoning.trim().is_empty() {
            return format!(
                "No reply from the endpoint for {secs} s (no reasoning, no answer): stopped, and the request sent \
                 again."
            );
        }
        let reasoned = self.reasoned.as_secs().max(1);
        let tail = if self.silent >= Duration::from_secs(10) {
            format!(", then no data for {silent} s")
        } else {
            String::new()
        };
        format!("No answer or action for {secs} s ({reasoned} s of it reasoning{tail}): stopped, and its notes handed back.")
    }

    /// What the model is told, in the same terms.
    fn told(&self) -> String {
        let secs = self.took.as_secs();
        if self.reasoning.trim().is_empty() {
            format!(
                "Your reply was stopped after {secs} seconds in which nothing came back from the endpoint, before you \
                 answered or took any action: this step's time is up."
            )
        } else {
            let reasoned = self.reasoned.as_secs().max(1);
            format!(
                "Your reply was stopped after {secs} seconds ({reasoned} of them reasoning), before you answered or took \
                 any action: this step's time is up."
            )
        }
    }
}

impl Engine {
    pub fn new(cfg: EngineConfig, parts: EngineParts) -> Result<Self, EngineError> {
        if cfg.max_budget_usd.is_some() {
            for m in std::iter::once(&cfg.model).chain(cfg.fallback_models.iter()) {
                if model_info(m).is_none() && !cfg.pricing.contains_key(m) {
                    return Err(EngineError::UnknownPricing(m.clone()));
                }
            }
        }
        let runtime = Runtime {
            model: cfg.model.clone(),
            max_thinking_tokens: cfg.max_thinking_tokens,
            effort: cfg.effort.clone(),
            fast: cfg.fast,
        };
        let permissions = Arc::new(RwLock::new(parts.permissions));
        let handle = EngineHandle {
            provider: parts.provider.clone(),
            known_models: Default::default(),
            cancel: Arc::new(Mutex::new(CancellationToken::new())),
            permissions: permissions.clone(),
            runtime: Arc::new(RwLock::new(runtime)),
            transcript: parts.transcript.clone(),
            snapshot: Default::default(),
            agents: Default::default(),
            steers: Default::default(),
            prompt_uuid: Default::default(),
            turn_running: Default::default(),
            turn_restore: Default::default(),
            skills_loaded: Default::default(),
            sink: parts.sink.clone(),
        };
        let mut tools = parts.tools;
        if cfg.autonomous && !cfg.is_subagent {
            tools.register(Arc::new(crate::finish::Finish));
        }
        // A prompt a command prints waits its turn behind permission prompts: one dialog at a time.
        let prompt_lock = Arc::new(tokio::sync::Mutex::new(()));
        struct PrompterShellInput(Arc<dyn PermissionPrompter>, Arc<tokio::sync::Mutex<()>>);
        #[async_trait::async_trait]
        impl kodact_tools::ShellInputPrompter for PrompterShellInput {
            async fn prompt(&self, prompt: String, masked: bool) -> Option<String> {
                let _one = self.1.lock().await;
                self.0.ask_shell_input(prompt, masked).await
            }
        }
        let mut tool_ctx = parts.tool_ctx;
        if tool_ctx.shell_input.is_none() && parts.prompter.answers_shell_input() {
            tool_ctx.shell_input =
                Some(Arc::new(PrompterShellInput(Arc::clone(&parts.prompter), Arc::clone(&prompt_lock))));
        }
        let shared = Arc::new(Shared {
            provider: parts.provider,
            tools,
            tool_ctx,
            permissions,
            hooks: {
                // Hook activity reaches hosts as `hook_started` / `hook_response` system lines
                // (shown with --include-hook-events).
                let sink = parts.sink.clone();
                let mut hooks = parts.hooks;
                hooks.observer = kodact_hooks::ObserverSlot(Some(Arc::new(move |subtype: &str, data: Value| {
                    sink.emit(EngineEvent::System { subtype: subtype.into(), data })
                })));
                hooks
            },
            prompter: parts.prompter,
            prompt_lock,
            sink: parts.sink,
            transcript: parts.transcript,
            history: parts.history,
            on_permission_update: Mutex::new(None),
            injection_noted: Mutex::new(HashSet::new()),
        });
        let initial_mode = shared.permissions.read().unwrap().mode.as_str().to_string();
        let session_context = cfg.initial_context.clone();
        Ok(Engine {
            cfg,
            shared,
            state: TurnState::default(),
            handle,
            system: parts.system,
            session_started: false,
            pending_move: None,
            session_context,
            verify: Default::default(),
            guard: Default::default(),
            named: Default::default(),
            watched: Default::default(),
            last_sent: Mutex::new(None),
            shell_edit_told: false,
            todo_steps: (0, crate::nudges::TODO_STEPS),
            clock_told: 0,
            clock_turn_told: 0,
            clock_turn_marks: (0, 0.0),
            carry_refused: HashSet::new(),
            last_carried: std::sync::atomic::AtomicBool::new(false),
            lost_reply_secs: 0.0,
            broken_reasoning: Mutex::new(None),
            ran_commands: vec![],
            constraints_told: false,
            unpinned: vec![],
            passing: None,
            passing_told: false,
            unmet_told: false,
            finish_asked: false,
            finish_checked: false,
            claims_told: false,
            reasoning_seen: false,
            turn_request: String::new(),
            limits: Default::default(),
            unsaved: None,
            stale_told: 0,
            stale_end_told: false,
            size_told: HashMap::new(),
            output_cap: None,
            cut_summary: None,
            reply_shrink: None,
            held: None,
            held_failures: 0,
            pending_finish: None,
            last_checked: 0,
            largest_step: 0,
            effort_loop: None,
            last_thought: 0,
            reply_secs: Vec::new(),
            reattach_context: false,
            carried_requests: vec![],
            lsp: None,
            time_up: Default::default(),
            reminders: vec![],
            start_source: "startup".into(),
            planning: false,
            last_mode: initial_mode,
        })
    }

    pub fn handle(&self) -> EngineHandle {
        self.handle.clone()
    }

    /// The shell commands run in the current (or last) turn, by this engine and its agents.
    pub fn ran_commands(&self) -> &[String] {
        &self.ran_commands
    }

    pub fn tools(&self) -> &ToolRegistry {
        &self.shared.tools
    }

    /// Offer tools that joined between turns (an MCP server a host added): each one the
    /// registry doesn't have yet. Returns how many joined; none while a turn's tools still run.
    pub fn add_tools(&mut self, tools: Vec<Arc<dyn kodact_tools::Tool>>) -> usize {
        let Some(shared) = Arc::get_mut(&mut self.shared) else { return 0 };
        let mut added = 0;
        for t in tools {
            if shared.tools.get(t.name()).is_none() {
                shared.tools.register(t);
                added += 1;
            }
        }
        added
    }

    /// The model provider, for side requests (titles, summaries) outside the conversation.
    pub fn provider(&self) -> Arc<dyn Provider> {
        self.shared.provider.clone()
    }

    /// Add a user message to the conversation without running a turn
    /// (`!command` output when the model shouldn't answer it).
    pub fn add_user_note(&mut self, text: impl Into<String>) {
        self.push_user(Message::user_text(text.into()), false, None, true);
    }

    /// The session goes on in a rebuilt engine (`/reload-*`): no SessionStart.
    pub fn skip_session_start(&mut self) {
        self.session_started = true;
    }

    /// Attach the memory and environment context to the next prompt again
    /// (the session moved to another directory).
    pub fn reattach_context(&mut self) {
        self.reattach_context = self.session_context.is_some();
    }

    /// What SessionStart hooks see as the `source` (`startup`, `resume`, `clear`).
    pub fn set_start_source(&mut self, source: &str) {
        self.start_source = source.to_string();
    }

    /// Notes still waiting for the next prompt (a session switch carries them over).
    pub fn take_reminders(&mut self) -> Vec<String> {
        std::mem::take(&mut self.reminders)
    }

    /// Start from another engine's conversation (a forked sub-agent, `/subtask`): its messages,
    /// cleared tool results and context size. Not its spend, which stays with the session that
    /// made it, and not its transcript chain or task list, unlike [`Engine::restore`].
    pub fn seed(&mut self, from: &TurnState) {
        self.state.messages = from.messages.clone();
        self.state.uuids = from.uuids.clone();
        self.state.meta = from.meta.clone();
        self.state.microcompacted = from.microcompacted.clone();
        self.state.thinking_prefixes = from.thinking_prefixes.clone();
        // Automatic compaction measures this before the first request.
        self.state.context_tokens = from.context_tokens;
        self.state.counted = from.counted;
        self.session_started = !self.state.messages.is_empty();
    }

    /// Give the model the messages sent while the turn ran, each as a user message of its
    /// own (said to come mid-task), and tell the host each one landed.
    fn deliver_steers(&mut self) {
        for steer in self.handle.take_steers() {
            let mut blocks = steer.content.clone().into_blocks();
            blocks.insert(0, ContentBlock::text(self.plan_words(STEER_REMINDER)));
            let msg = Message::user(blocks);
            self.push_user(msg, false, None, false);
            // The host's own id and words, so it can tell which of its messages landed.
            self.emit(EngineEvent::PromptAccepted {
                message: Message::user(steer.content.into_blocks()),
                uuid: steer.uuid,
            });
        }
    }

    /// Tell the model something with the next prompt (a system reminder).
    /// The directory EnterWorktree or ExitWorktree asked the session to move to, taken once.
    pub fn take_pending_move(&mut self) -> Option<std::path::PathBuf> {
        self.pending_move.take()
    }

    pub fn remind(&mut self, text: impl Into<String>) {
        self.reminders.push(text.into());
    }

    /// The context the next request will carry: the last size the server reported plus an
    /// estimate for messages added since. With no reported size (some servers send no usage),
    /// an estimate of the whole request.
    pub fn projected_context_tokens(&self) -> u64 {
        let msgs = &self.state.messages;
        if self.state.context_tokens == 0 {
            if msgs.is_empty() {
                return 0;
            }
            let system: usize = self.system.iter().map(|b| b.text.len()).sum();
            let tools: usize =
                self.shared.tools.specs().iter().map(|t| t.description.len() + t.input_schema.to_string().len()).sum();
            return self.estimate_sent(msgs) + ((system + tools) / 4) as u64;
        }
        let from = self.state.counted.min(msgs.len());
        self.state.context_tokens + self.estimate_sent(&msgs[from..])
    }

    /// The reply budget of the next request to `model`: the output cap, but no more than the
    /// room the model's context window has left after the prompt ([`fit_reply`]). The window is
    /// the model's own (its limits, `modelLimits`, `KODACT_CONTEXT_WINDOW`, what the endpoint
    /// reports), never the `--autocompact` window, which may be set lower to compact early.
    fn reply_budget(&self, model: &str) -> u32 {
        let cap = self.output_cap.unwrap_or_else(|| self.base_output_cap(model));
        let window = kodact_api::models::model_info_or_default(model).context_window;
        let fitted = fit_reply(cap, window, self.projected_context_tokens());
        self.reply_shrink.map_or(fitted, |s| fitted.min(s))
    }

    /// The reply a one-off request to `model` outside the conversation may ask for (the Finish
    /// check, `/goal`'s check): the model's own reply cap, as the turn's requests get it, fitted
    /// to what its window leaves after that request's prompt of `prompt_bytes`. A reasoning model
    /// reasons from the same budget before it answers, so a fixed figure cut verdicts off
    /// unwritten: on the 2026-11-17 runs a summary call reasoned 20,000 to 32,000 tokens before
    /// writing a word. A cap is a ceiling: a model that answers in 200 tokens uses 200.
    pub fn side_reply_cap(&self, model: &str, prompt_bytes: usize) -> u32 {
        let info = kodact_api::models::model_info_or_default(model);
        let cap = self.base_output_cap(model).min(info.max_output);
        let prompt = u64::try_from(prompt_bytes / kodact_compact::BYTES_PER_TOKEN).unwrap_or(u64::MAX);
        fit_reply(cap, info.context_window, prompt)
    }

    /// The reply cap before any raise for the turn. The user's (`KODACT_MAX_OUTPUT_TOKENS`) when
    /// set; otherwise the model's own reply limit: the one the user (`modelLimits`) or its
    /// endpoint (its model list, LiteLLM's `/model/info`, a refusal) stated, else the built-in
    /// table's, else a quarter of its window ([`kodact_api::models::guessed_max_output`]). Never
    /// a fixed figure: a fixed 32,000 cut a large model's replies (and its reasoning) short for
    /// nothing. A cap is a ceiling, and each request is fitted to the room its window has left.
    fn base_output_cap(&self, model: &str) -> u32 {
        if self.cfg.escalate_output {
            kodact_api::models::model_info_or_default(model).max_output
        } else {
            self.cfg.max_output_tokens
        }
    }

    /// The window compaction is measured against, for `model`.
    pub fn context_window(&self, model: &str) -> u64 {
        self.compact_window(model)
    }

    /// The context size at which automatic compaction runs, for `model`.
    pub fn autocompact_at(&self, model: &str) -> u64 {
        kodact_compact::autocompact_threshold(self.compact_window(model), self.cfg.max_output_tokens)
    }

    /// The model provider's short name (`messages`, `openai`, `mock`).
    /// The name of the endpoint serving the session's model now (`openai`, `messages`,
    /// `gemini`): with several endpoints, the one the model routes to.
    pub fn provider_name(&self) -> String {
        let model = self.handle().model();
        kodact_api::serving(&self.shared.provider, &model).name().to_string()
    }

    pub fn tool_ctx(&self) -> &ToolContext {
        &self.shared.tool_ctx
    }

    pub fn transcript(&self) -> &Arc<Transcript> {
        &self.shared.transcript
    }

    pub fn history(&self) -> &Arc<FileHistory> {
        &self.shared.history
    }

    /// Tell Notification hooks the session waits for the person's next prompt.
    pub fn notify_idle(&self) {
        crate::exec::notify(&self.shared, "idle_prompt", "KodAct is waiting for your input".into());
    }

    pub fn hooks(&self) -> &HookRunner {
        &self.shared.hooks
    }

    /// The prompter tools of this engine ask through (share it with sub-agents).
    pub fn prompter(&self) -> Arc<dyn PermissionPrompter> {
        self.shared.prompter.clone()
    }

    pub fn system(&self) -> &[SystemBlock] {
        &self.system
    }

    pub fn set_system(&mut self, system: Vec<SystemBlock>) {
        self.system = system;
    }

    pub fn set_permission_update_handler(&self, f: PermissionUpdateHandler) {
        *self.shared.on_permission_update.lock().unwrap() = Some(f);
    }

    /// Load a resumed conversation (contract C5).
    pub fn restore(&mut self, loaded: &kodact_session::LoadedSession) {
        self.state.messages = loaded.messages.iter().map(|e| e.message.clone()).collect();
        self.state.uuids = loaded.messages.iter().map(|e| e.uuid.clone()).collect();
        self.state.meta = loaded.messages.iter().filter(|e| e.is_meta).map(|e| e.uuid.clone()).collect();
        self.state.microcompacted = loaded.microcompacted.clone();
        self.state.thinking_prefixes = loaded.thinking_prefixes.clone();
        self.state.thinking_model = loaded.model.clone();
        // A resumed session still gets SessionStart (source "resume") with its next
        // prompt; a sub-agent's context is already in its messages.
        if self.cfg.is_subagent {
            self.session_started = !self.state.messages.is_empty();
        }
        self.shared.transcript.continue_from(loaded);
        self.carried_requests = loaded.requests.clone().unwrap_or_default();
        if loaded.cut_off && !self.cfg.is_subagent {
            self.recover_cut_off_turn();
        }
        // The plan survives a resume: the last TodoWrite list becomes the current one.
        let last_todos = self.state.messages.iter().rev().flat_map(|m| m.tool_uses().collect::<Vec<_>>()).find_map(
            |(_, name, input)| {
                (name == "TodoWrite").then(|| input.get("todos").and_then(Value::as_array).cloned()).flatten()
            },
        );
        if let Some(todos) = last_todos.or_else(|| loaded.todos.clone()) {
            *self.shared.tool_ctx.todos.lock().unwrap() = todos;
        }
    }

    /// The resumed conversation's last turn never ended: KodAct was killed or crashed in it
    /// (GOALS pillar 2). The model is told with the next prompt which calls have no result,
    /// so it checks what they did instead of trusting or blindly repeating them.
    fn recover_cut_off_turn(&mut self) {
        let answered: HashSet<&str> = self
            .state
            .messages
            .iter()
            .flat_map(|m| m.content.iter())
            .filter_map(|b| match b {
                ContentBlock::ToolResult { tool_use_id, .. } => Some(tool_use_id.as_str()),
                _ => None,
            })
            .collect();
        let pending: Vec<String> = self
            .state
            .messages
            .iter()
            .flat_map(|m| m.tool_uses().collect::<Vec<_>>())
            .filter(|(id, _, _)| !answered.contains(id))
            .map(|(_, name, _)| name.to_string())
            .collect();
        let mut text = String::from(
            "The previous turn of this conversation did not end: KodAct was stopped or crashed while it was \
             running, so the work it was doing may be half done.",
        );
        if !pending.is_empty() {
            text.push_str(&format!(
                " These tool calls were under way and returned nothing: {}. Each may have run fully, partly \
                 or not at all.",
                pending.join(", ")
            ));
        }
        text.push_str(
            " Before continuing, look at the current state (the files concerned, `git status` in a repository, \
             any process that should be running) and carry on from what is really there; don't assume a step \
             was done, and don't repeat one that was.",
        );
        self.reminders.push(text);
        self.notice(
            NoticeLevel::Warning,
            "The last turn of this session was cut off (KodAct was stopped or crashed mid-turn). The next prompt \
             continues from the state it left.",
        );
        self.system_event("turn_recovered", json!({"pending": pending}));
    }

    /// The model's notes (the Notes tool), for re-attaching after compaction (GOALS pillar 5):
    /// in full within a share of the window (a twentieth of its tokens, half of what the
    /// carried requests get), otherwise their end, which is the latest, with the way to read
    /// the rest.
    pub(crate) fn notes_context(&self, window: u64) -> Option<String> {
        let notes = self.shared.tool_ctx.notes_text();
        if notes.trim().is_empty() {
            return None;
        }
        // About four characters to a token.
        let room = usize::try_from(window / 20 * 4).unwrap_or(usize::MAX).max(2_000);
        let total = notes.chars().count();
        let body = if total > room {
            let tail: String = notes.chars().skip(total - room).collect();
            let tail = tail.split_once('\n').map(|(_, rest)| rest.to_string()).unwrap_or(tail);
            format!("(the earlier notes are left out here; `Notes` with action `read` returns all of them)\n{tail}")
        } else {
            notes
        };
        Some(format!("Your notes (the Notes tool) at the time of compaction. Keep them up to date:\n{body}"))
    }

    /// The files this session read or wrote that still exist, for the message after compaction:
    /// a summary may drop a path, and the model then guesses it or searches again. Paths only,
    /// at most [`FILES_LISTED`], relative to the project where they are inside it.
    fn files_context(&self) -> Option<String> {
        let root = &self.shared.tool_ctx.project_dir;
        let mut files: Vec<String> = self
            .shared
            .tool_ctx
            .files
            .touched()
            .into_iter()
            .filter(|p| p.is_file())
            .map(|p| p.strip_prefix(root).map(|r| r.to_path_buf()).unwrap_or(p).display().to_string())
            .collect();
        if files.is_empty() {
            return None;
        }
        files.sort();
        // At most FILES_LISTED paths and FILES_CHARS characters, whichever comes first.
        let mut kept = 0;
        let mut chars = 0;
        for f in &files {
            if kept == FILES_LISTED || chars + f.len() > FILES_CHARS {
                break;
            }
            chars += f.len() + 3;
            kept += 1;
        }
        let more = files.len() - kept;
        files.truncate(kept);
        if files.is_empty() {
            return None;
        }
        let mut text = format!(
            "Files you read or wrote before compaction (they are on disk; Read one again before editing it):\n- {}",
            files.join("\n- ")
        );
        if more > 0 {
            text.push_str(&format!("\n- and {more} more"));
        }
        Some(text)
    }

    /// Do this session's replies carry reasoning? Seen in a reply, or in the history a resumed
    /// session brought back.
    fn reasons(&self) -> bool {
        self.reasoning_seen
            || self.state.messages.iter().any(|m| m.content.iter().any(|b| matches!(b, ContentBlock::Thinking { .. })))
    }

    /// The current task list, for re-attaching after compaction (GOALS pillar 5).
    fn plan_context(&self) -> Option<String> {
        let todos = self.shared.tool_ctx.todos.lock().unwrap().clone();
        if todos.is_empty() {
            return None;
        }
        let lines: Vec<String> = todos
            .iter()
            .map(|t| {
                format!(
                    "- [{}] {}",
                    t.get("status").and_then(Value::as_str).unwrap_or("pending"),
                    t.get("content").and_then(Value::as_str).unwrap_or_default()
                )
            })
            .collect();
        Some(self.plan_words(&format!(
            "Your task list (TodoWrite) at the time of compaction. Keep it up to date as you continue:\n{}",
            lines.join("\n")
        )))
    }

    pub fn emit(&self, ev: EngineEvent) {
        self.shared.sink.emit(ev);
    }

    fn notice(&self, level: NoticeLevel, text: impl Into<String>) {
        self.emit(EngineEvent::Notice { level, text: text.into() });
    }

    fn mode_str(&self) -> &'static str {
        self.shared.permissions.read().unwrap().mode.as_str()
    }

    /// Detect permission mode changes (at turn start or mid-turn) and return a
    /// `<system-reminder>` body explaining the active mode and its rules.
    fn mode_reminder(&mut self, mid_turn: bool) -> Option<String> {
        if self.cfg.is_subagent {
            return None;
        }
        let cur = self.mode_str();
        let changed = cur != self.last_mode;
        let planning = cur == "plan";
        let note = if planning && (!mid_turn || changed) {
            Some(PLAN_MODE_REMINDER.to_string())
        } else if !planning && self.planning {
            let def = kodact_permissions::PermissionMode::parse(cur).map(|m| m.definition()).unwrap_or("");
            Some(format!(
                "Plan mode is off (the permission mode is now {cur}). You may change files and run commands again. {def} Do not mention, analyze, or speculate about permission prompts in your reasoning or reply; invoke tools normally and let the runtime enforce approvals."
            ))
        } else if changed {
            let parsed = kodact_permissions::PermissionMode::parse(cur);
            let label = parsed.map(|m| m.label()).unwrap_or(cur);
            let def = parsed.map(|m| m.definition()).unwrap_or("");
            let when = if mid_turn { " mid-turn" } else { "" };
            Some(format!(
                "The user switched the permission mode to {label} ({cur}){when}. {def} This change is active immediately. Do not mention, analyze, or speculate about permission prompts in your reasoning or reply; invoke tools normally and let the runtime enforce approvals."
            ))
        } else {
            None
        };
        self.planning = planning;
        self.last_mode = cur.to_string();
        note
    }

    /// KodAct knows `model`'s price (built in, or `modelPricing`).
    pub fn has_price(&self, model: &str) -> bool {
        self.pricing_for(model).is_some()
    }

    fn pricing_for(&self, model: &str) -> Option<Pricing> {
        self.cfg.pricing.get(model).copied().or_else(|| model_info(model).map(Pricing::from_model))
    }

    /// Record a message in state and transcript; returns its uuid.
    pub(crate) fn push_user(
        &mut self,
        msg: Message,
        is_meta: bool,
        tool_use_result: Option<Value>,
        emit: bool,
    ) -> String {
        let extra = match &tool_use_result {
            Some(v) => json!({"toolUseResult": v}),
            None => json!({}),
        };
        let uuid = self.shared.transcript.append_user(&msg, is_meta, extra);
        self.record_user(msg, uuid, is_meta, tool_use_result, emit)
    }

    /// A prompt, stored under the host's id when it gave one.
    fn push_user_as(&mut self, msg: Message, uuid: Option<String>) -> String {
        let uuid = self.shared.transcript.append_user_as(&msg, uuid);
        self.record_user(msg, uuid, false, None, false)
    }

    fn record_user(
        &mut self,
        msg: Message,
        uuid: String,
        is_meta: bool,
        tool_use_result: Option<Value>,
        emit: bool,
    ) -> String {
        if emit {
            self.emit(EngineEvent::User {
                message: msg.clone(),
                uuid: uuid.clone(),
                tool_use_result,
                is_meta,
                parent_tool_use_id: None,
            });
        }
        if is_meta {
            self.state.meta.insert(uuid.clone());
        }
        self.state.messages.push(msg);
        self.state.uuids.push(uuid.clone());
        uuid
    }

    fn push_assistant(&mut self, msg: ApiMessage) -> String {
        let uuid = self.shared.transcript.append_assistant(&msg);
        if let Some(sent) = self.last_sent.lock().unwrap().take() {
            let records = crate::prefix::record(sent, &msg.content);
            if !records.is_empty() {
                let blocks: Map<String, Value> = records.iter().map(|(k, v)| (k.clone(), json!(v))).collect();
                self.shared.transcript.record_thinking_prefixes(Value::Object(blocks));
                self.state.thinking_prefixes.extend(records);
            }
        }
        self.emit(EngineEvent::Assistant { message: msg.clone(), uuid: uuid.clone(), parent_tool_use_id: None });
        self.state.messages.push(msg.to_message());
        self.state.uuids.push(uuid.clone());
        uuid
    }

    /// The conversation goes on with the current model: when it is another
    /// one than the model that wrote the thinking blocks so far, those blocks
    /// are dropped (another model or provider rejects their signatures),
    /// and everything else is kept, so the new model sees the whole chat.
    pub fn adopt_model(&mut self) {
        let model = self.handle.model();
        if self.state.thinking_model.as_deref().is_some_and(|m| !same_model(m, &model)) {
            for m in &mut self.state.messages {
                m.content
                    .retain(|b| !matches!(b, ContentBlock::Thinking { .. } | ContentBlock::RedactedThinking { .. }));
                // What the last model attached (Gemini's thought signatures) is
                // that model's: another one refuses it. Calls without one get
                // the wire's placeholder where the new model needs it.
                for b in &mut m.content {
                    if let ContentBlock::ToolUse { provider, .. } | ContentBlock::Text { provider, .. } = b {
                        *provider = None;
                    }
                }
            }
            // A message left empty stays in place (its uuid lines up with
            // it); requests skip empty messages.
        }
        self.state.thinking_model = Some(model);
    }

    /// Packages `command` installed with no version that the project doesn't name, with the
    /// version its output reports (`nudges.unpinnedInstalls`).
    fn note_installs(&mut self, command: &str, output: &str) {
        let names = crate::installs::unpinned_in(command);
        if names.is_empty() {
            return;
        }
        let root = self.shared.tool_ctx.project_dir.clone();
        let versions = crate::installs::installed_versions(output);
        for name in names {
            let key = name.replace(['_', '.'], "-");
            let version = versions.iter().find(|(n, _)| *n == key).map(|(_, v)| v.clone());
            match self.unpinned.iter_mut().find(|(u, _)| u.name == name) {
                // Installed again: the version the checks now run against.
                Some((u, _)) => {
                    if version.is_some() {
                        u.version = version;
                    }
                }
                None if !crate::installs::project_names(&root, &name) => {
                    self.unpinned.push((crate::installs::Unpinned { name, version }, false))
                }
                None => {}
            }
        }
    }

    /// Tell the host about something (`system/<subtype>`) without recording it.
    pub fn announce(&self, subtype: &str, data: Value) {
        self.emit(EngineEvent::System { subtype: subtype.into(), data });
    }

    /// KodAct's notes about the task list, naming the task tools when they are offered in place of
    /// TodoWrite (`tools.tasks`).
    fn plan_words(&self, text: &str) -> String {
        if self.shared.tools.get("TaskCreate").is_some() {
            crate::prompts::for_task_tools(text)
        } else {
            text.to_string()
        }
    }

    /// TodoWrite items not marked completed, as "[status] content".
    fn unfinished_todos(&self) -> Vec<String> {
        self.shared
            .tool_ctx
            .todos
            .lock()
            .unwrap()
            .iter()
            .filter_map(|t| {
                let status = t.get("status").and_then(Value::as_str).unwrap_or("pending");
                let content = t.get("content").and_then(Value::as_str).unwrap_or("");
                (status != "completed" && !content.is_empty()).then(|| format!("[{status}] {content}"))
            })
            .collect()
    }

    /// How long to wait before trying a failed model call again, or `None` to give up, in every
    /// run. A stream that broke before its first event counts as a lost connection; an endpoint
    /// that says it is down for maintenance is waited out; and a "model not found" after the
    /// model has already answered in this run is the endpoint losing it for a moment, not a
    /// wrong name. A spent quota is not waited for (`is_retryable` says no).
    pub(crate) fn api_retry_wait(&self, e: &ApiError, retries: u32) -> Option<Duration> {
        let answered = || self.state.messages.iter().any(|m| m.role == kodact_types::Role::Assistant);
        let passes = e.is_retryable()
            || e.is_outage()
            || (e.is_model_missing() && answered())
            || matches!(e, ApiError::Parse(m) if m.starts_with("stream ended"));
        // Every run, attended or not: an outage or a 429 is waited out (Esc stops the wait). An
        // endpoint that can't be reached before it ever answered is a setting to fix, not an
        // outage to wait for, in a session with a person at the prompt: said at once. A script
        // (`-p`, `--autonomous`) has nobody to fix it at once and is often one of many runs, so
        // a network that drops for a moment (a name lookup that fails, a VPN reconnecting) is
        // waited out there; a wrong URL still ends the run after the retries.
        let unattended = self.cfg.autonomous || self.cfg.one_shot;
        let unreached = !answered() && matches!(e, ApiError::Network { .. });
        if !passes || (!unattended && unreached) {
            return None;
        }
        // A `-p` run that never reached the endpoint: a few short tries (about half a minute),
        // enough for a network that drops for a moment, not minutes on a mistyped URL.
        if unreached && !self.cfg.autonomous && retries >= FIRST_CONTACT_RETRIES {
            return None;
        }
        // KODACT_MAX_RETRIES, the person's own cap on retries, holds here too (0: none).
        if let Some(max) = std::env::var("KODACT_MAX_RETRIES").ok().and_then(|v| v.trim().parse::<u32>().ok()) {
            if retries >= max {
                return None;
            }
        }
        // The endpoint asks for longer than a retry sleeps. Sooner, it refuses again: ten tries a
        // minute apart would spend ten minutes to show the same error. So the wait is taken in
        // full or not at all. A person at the prompt is told how long and decides; an unattended
        // run waits when the wait fits its time (`--max-time`), or, with no limit set, the time
        // its retries would have taken anyway.
        if let Some(asked) = e.long_wait() {
            let fits = match &self.cfg.time_limit {
                Some(t) => t.remaining() > asked + API_RETRY_RESERVE,
                None => self.cfg.autonomous && asked <= API_RETRY_MAX_WAIT * API_RETRY_ATTEMPTS,
            };
            return fits.then_some(asked);
        }
        let backoff = self.cfg.api_retry_wait.saturating_mul(1 << retries.min(6));
        let retry_after = match e {
            ApiError::Http { retry_after: Some(d), .. } => *d,
            _ => Duration::ZERO,
        };
        // Spread the retries of runs that failed together (they share the endpoint's limits).
        let nanos =
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().subsec_nanos();
        let jitter = backoff.mul_f64(f64::from(nanos % 1000) / 4000.0);
        let wait = (backoff + jitter).max(retry_after).min(API_RETRY_MAX_WAIT);
        match &self.cfg.time_limit {
            Some(t) => (retries < API_RETRY_MAX_ATTEMPTS && t.remaining() > wait + API_RETRY_RESERVE).then_some(wait),
            None => (retries < API_RETRY_ATTEMPTS).then_some(wait),
        }
    }

    /// How many retries [`Self::api_retry_wait`] allows at most: `KODACT_MAX_RETRIES`, else
    /// more for a run with a time limit, which stops on its clock instead.
    fn api_retry_cap(&self) -> u32 {
        std::env::var("KODACT_MAX_RETRIES")
            .ok()
            .and_then(|v| v.trim().parse::<u32>().ok())
            .unwrap_or(if self.cfg.time_limit.is_some() { API_RETRY_MAX_ATTEMPTS } else { API_RETRY_ATTEMPTS })
    }

    fn system_event(&self, subtype: &str, data: Value) {
        self.shared.transcript.append_system(subtype, data.clone());
        self.emit(EngineEvent::System { subtype: subtype.into(), data });
    }

    /// The tools the model is offered: all of them but those a running skill
    /// took away for this turn (`disallowed-tools`).
    fn offered_tools(&self) -> Vec<kodact_types::ToolSpec> {
        let perms = self.shared.permissions.read().unwrap();
        let mut specs = self.shared.tools.specs();
        if !perms.turn_removed.is_empty() {
            specs.retain(|s| !perms.removed_this_turn(&s.name));
        }
        specs
    }

    fn build_request(&self, model: &str) -> MessagesRequest {
        let mut rt = self.handle.runtime.read().unwrap().clone();
        if let Some(l) = &self.effort_loop {
            rt.effort = Some(l.level().to_string());
        }
        crate::snapshot::assemble(
            model,
            &rt,
            RequestParts {
                messages: &self.state.messages,
                microcompacted: &self.state.microcompacted,
                system: &self.system,
                tools: self.offered_tools(),
                max_output_tokens: self.reply_budget(model),
                json_schema: self.cfg.json_schema.as_ref(),
                metadata_user_id: self.cfg.metadata_user_id.as_deref(),
                provider_name: self.shared.provider.name(),
            },
        )
    }

    /// Publish the state for readers outside the turn ([`EngineHandle::snapshot`]): the driver
    /// calls this while idle; the engine itself after each model call, each tool batch and at
    /// the end of a turn.
    pub fn publish(&self) {
        self.publish_with(None);
    }

    fn publish_with(&self, turn: Option<TurnProgress>) {
        // Nobody reads a sub-agent's snapshot (its caller reports for it): skip the copy.
        if self.cfg.is_subagent {
            return;
        }
        let snap = EngineSnapshot {
            messages: Arc::new(self.state.messages.clone()),
            microcompacted: Arc::new(self.state.microcompacted.clone()),
            thinking_prefixes: Arc::new(self.state.thinking_prefixes.clone()),
            system: Arc::new(self.system.clone()),
            tools: Arc::new(self.shared.tools.specs()),
            total_usage: self.state.total_usage.clone(),
            total_cost_usd: self.state.total_cost_usd,
            model_usage: self.state.model_usage.clone(),
            unpriced: self.state.unpriced.iter().cloned().collect(),
            context_tokens: self.projected_context_tokens(),
            turn,
            provider_name: self.shared.provider.name().to_string(),
            max_output_tokens: self.cfg.max_output_tokens,
            json_schema: self.cfg.json_schema.clone(),
            metadata_user_id: self.cfg.metadata_user_id.clone(),
            autocompact_window: self.cfg.autocompact_window,
            auto_compact: self.cfg.auto_compact,
        };
        *self.handle.snapshot.write().unwrap() = Arc::new(snap);
    }

    fn publish_turn(&self, started: Instant, turn: &TurnAcc) {
        self.publish_with(Some(TurnProgress {
            started,
            api_calls: turn.api_calls,
            api_ms: turn.api_ms,
            tool_calls: turn.tool_calls,
        }));
    }

    /// Stream one model response, emitting events. Keeps a usable partial on interrupt.
    /// One model call of the turn. `watch`: stop a reply that repeats itself as it streams.
    async fn stream_once(
        &self,
        req: MessagesRequest,
        cancel: &CancellationToken,
        watch: bool,
        think_until: Option<Instant>,
    ) -> StreamOutcome {
        self.stream_inner(req, cancel, true, watch, think_until).await
    }

    async fn stream_inner(
        &self,
        req: MessagesRequest,
        cancel: &CancellationToken,
        emit: bool,
        watch: bool,
        think_until: Option<Instant>,
    ) -> StreamOutcome {
        let mut req = req;
        let (sent, dropped) = crate::prefix::guard(&mut req, &self.state.thinking_prefixes);
        if dropped > 0 {
            tracing::debug!(dropped, "thinking left out: the history it was written on changed");
        }
        *self.last_sent.lock().unwrap() = Some(sent);
        *self.broken_reasoning.lock().unwrap() = None;
        let started = Instant::now();
        // A stream that breaks mid-reply: what it had reasoned is kept for the request sent again.
        let keep_reasoning = |acc: &MessageAccumulator| {
            let reasoning = acc.snapshot().map(|m| reasoning_of(&m.content)).unwrap_or_default();
            if !reasoning.trim().is_empty() {
                *self.broken_reasoning.lock().unwrap() = Some((reasoning, started.elapsed()));
            }
        };
        let mut stream = match self.shared.provider.stream(req, cancel.clone()).await {
            Ok(s) => s,
            Err(ApiError::Cancelled) => return StreamOutcome::Interrupted(None),
            Err(e) => return StreamOutcome::Failed(e),
        };
        let mut acc = MessageAccumulator::new();
        let mut stopped: HashSet<usize> = HashSet::new();
        let mut watcher = crate::repeat::Watcher::default();
        // The thinking time-box: armed while the reply is still all thinking. Once it answers or
        // starts a tool call it is never cut: stopping an action halfway does more harm than good.
        let boxed = think_until.is_some();
        let time_box = tokio::time::sleep_until(tokio::time::Instant::from_std(
            think_until.unwrap_or_else(|| Instant::now() + Duration::from_secs(86_400)),
        ));
        tokio::pin!(time_box);
        let mut acted = false;
        // When the endpoint last sent anything, and the span its reasoning covered.
        let mut last_event = started;
        let mut thought: Option<(Instant, Instant)> = None;
        loop {
            let next = tokio::select! {
                n = stream.next() => n,
                _ = cancel.cancelled() => Some(Err(ApiError::Cancelled)),
                _ = &mut time_box, if boxed && !acted => {
                    // Dropping the stream ends the request: the server stops generating.
                    let reasoning = acc.snapshot().map(|m| reasoning_of(&m.content)).unwrap_or_default();
                    return StreamOutcome::TimeBoxed(TimeBoxed {
                        reasoning,
                        took: started.elapsed(),
                        reasoned: thought.map(|(a, b)| b.duration_since(a)).unwrap_or_default(),
                        silent: last_event.elapsed(),
                    });
                }
            };
            match next {
                Some(Ok(ev)) => {
                    let now = Instant::now();
                    last_event = now;
                    if let StreamEvent::ContentBlockDelta { delta: kodact_types::Delta::ThinkingDelta { .. }, .. } = &ev
                    {
                        thought = Some((thought.map_or(now, |(a, _)| a), now));
                    }
                    if let StreamEvent::ContentBlockStop { index } = &ev {
                        stopped.insert(*index);
                    }
                    acted = acted
                        || match &ev {
                            StreamEvent::ContentBlockStart { content_block, .. } => {
                                matches!(content_block, ContentBlock::Text { .. } | ContentBlock::ToolUse { .. })
                            }
                            StreamEvent::ContentBlockDelta { delta, .. } => matches!(
                                delta,
                                kodact_types::Delta::TextDelta { .. } | kodact_types::Delta::InputJsonDelta { .. }
                            ),
                            _ => false,
                        };
                    if watch {
                        let repeating = match &ev {
                            StreamEvent::ContentBlockStart { .. } => {
                                watcher.reset();
                                None
                            }
                            StreamEvent::ContentBlockDelta {
                                delta: kodact_types::Delta::TextDelta { text }, ..
                            } => watcher.push(text, false),
                            StreamEvent::ContentBlockDelta {
                                delta: kodact_types::Delta::ThinkingDelta { thinking },
                                ..
                            } => watcher.push(thinking, true),
                            _ => None,
                        };
                        // Dropping the stream ends the request.
                        if let Some(r) = repeating {
                            return StreamOutcome::Repeating(r);
                        }
                    }
                    if let Err(e) = acc.push(&ev) {
                        keep_reasoning(&acc);
                        return StreamOutcome::Failed(e);
                    }
                    if emit {
                        self.emit(EngineEvent::Stream { event: ev, parent_tool_use_id: None });
                    }
                }
                Some(Err(ApiError::Cancelled)) => {
                    let partial = acc.snapshot().cloned().map(|mut m| {
                        // Keep text and finished tool calls only (contract C3).
                        let mut i = 0;
                        m.content.retain(|b| {
                            let keep = match b {
                                ContentBlock::ToolUse { .. } => stopped.contains(&i),
                                ContentBlock::Text { text, .. } => !text.is_empty(),
                                ContentBlock::Thinking { signature, .. } => {
                                    !signature.is_empty() && stopped.contains(&i)
                                }
                                _ => stopped.contains(&i),
                            };
                            i += 1;
                            keep
                        });
                        m.stop_reason = None;
                        m
                    });
                    return StreamOutcome::Interrupted(partial.filter(|m| !m.content.is_empty()));
                }
                Some(Err(e)) => {
                    keep_reasoning(&acc);
                    return StreamOutcome::Failed(e);
                }
                None => break,
            }
        }
        match acc.finish() {
            Ok(m) => StreamOutcome::Done(m),
            Err(e) => StreamOutcome::Failed(e),
        }
    }

    /// Requests for `model` go out in fast mode: it's on and the model offers it.
    fn sends_fast(&self, model: &str) -> bool {
        crate::snapshot::sends_fast(&self.handle.runtime(), model, self.shared.provider.name())
    }

    /// Take the conversation's size from a reply in it, which is pushed right after: what its
    /// request held, plus what the next request carries of the reply. Its reasoning counts only
    /// when the next request sends reasoning back (the provider's own way, or `carryReasoning`).
    /// Otherwise, over chat completions, it is gone after the reply, and counting it compacted
    /// conversations at a quarter of the window (9ef0955: 24k tokens in the request plus a 32k
    /// reply that was all reasoning, counted as 56k).
    fn measure_context(&mut self, model: &str, reply: &ApiMessage) {
        let u = &reply.usage;
        let input = u.input_tokens + u.cache_read_input_tokens + u.cache_creation_input_tokens;
        // A server that reports no input tokens reports no usable size: 0 makes
        // `projected_context_tokens` estimate the whole request instead.
        self.state.context_tokens = if input == 0 {
            0
        } else if self.keeps_reasoning(model) {
            input + u.output_tokens
        } else {
            // The reply's text and calls, as their share of its output (by characters). With no
            // reasoning in it, that's all of the output, as before.
            let msg = [reply.to_message()];
            let all = kodact_compact::estimate_sent_tokens(&msg, true);
            let sent = kodact_compact::estimate_sent_tokens(&msg, false);
            // Reasoning the endpoint counted but never sent isn't in the reply's text either:
            // leave it out before sharing the rest by characters.
            let shown =
                if all == sent { u.output_tokens.saturating_sub(u.reasoning_output_tokens) } else { u.output_tokens };
            let carried = if all == 0 { shown } else { (shown as u128 * sent as u128 / all as u128) as u64 };
            input + carried
        };
        self.state.counted = self.state.messages.len() + 1;
    }

    /// Estimate `msgs` as a request carries them: without reasoning when it leaves it out.
    fn estimate_sent(&self, msgs: &[Message]) -> u64 {
        kodact_compact::estimate_sent_tokens(msgs, self.keeps_reasoning(&self.handle.model()))
    }

    /// Count a request's tokens and cost toward the session. The conversation's size is
    /// [`Self::measure_context`]'s: a summary or a side question isn't the conversation.
    fn record_usage(&mut self, model: &str, usage: &Usage, turn: &mut TurnAcc) {
        turn.usage.add(usage);
        self.state.total_usage.add(usage);
        let pricing = self.pricing_for(model);
        if pricing.is_none() && (usage.input_tokens > 0 || usage.output_tokens > 0) {
            self.state.unpriced.insert(model.to_string());
        }
        let mut cost = pricing.map(|p| p.cost(usage)).unwrap_or(0.0);
        if self.sends_fast(model) {
            cost *= FAST_PRICE_MULTIPLIER;
        }
        self.state.total_cost_usd += cost;
        let window = self.compact_window(model);
        let e = self.state.model_usage.entry(model.to_string()).or_insert_with(|| {
            json!({"inputTokens": 0, "outputTokens": 0, "cacheReadInputTokens": 0, "cacheCreationInputTokens": 0,
                   "webSearchRequests": 0, "costUSD": 0.0, "contextWindow": window})
        });
        let add = |e: &mut Value, k: &str, n: u64| e[k] = json!(e[k].as_u64().unwrap_or(0) + n);
        add(e, "inputTokens", usage.input_tokens);
        add(e, "outputTokens", usage.output_tokens);
        add(e, "cacheReadInputTokens", usage.cache_read_input_tokens);
        add(e, "cacheCreationInputTokens", usage.cache_creation_input_tokens);
        if let Some(n) =
            usage.server_tool_use.as_ref().and_then(|s| s.get("web_search_requests")).and_then(Value::as_u64)
        {
            add(e, "webSearchRequests", n);
        }
        e["costUSD"] = json!(e["costUSD"].as_f64().unwrap_or(0.0) + cost);
    }

    fn compact_window(&self, model: &str) -> u64 {
        self.cfg.autocompact_window.unwrap_or_else(|| kodact_api::models::model_info_or_default(model).context_window)
    }

    /// Micro-compact and, if the window is nearly full, summarize (contract C9).
    async fn maybe_compact(
        &mut self,
        model: &str,
        continue_work: bool,
        cancel: &CancellationToken,
        turn: &mut TurnAcc,
    ) {
        let window = self.compact_window(model);
        let max_out = self.cfg.max_output_tokens;
        // What the next request will hold: the last reported size plus everything added since
        // (a batch of large tool results can push it over the window in one step).
        let used = self.projected_context_tokens();
        if used > kodact_compact::micro_threshold(window, max_out) {
            let ids = kodact_compact::micro_candidates(&self.state.messages, &self.state.microcompacted);
            if !ids.is_empty() {
                self.shared.transcript.append_system("microcompact", json!({"toolUseIds": ids}));
                self.shared.tool_ctx.files.forget_views(&ids);
                // The cleared results are gone from the model's view: re-running one isn't a loop.
                self.guard.forget_results();
                self.state.microcompacted.extend(ids);
            }
        }
        let threshold = kodact_compact::autocompact_threshold(window, max_out);
        let used = self.counted_near(model, used, threshold).await;
        if used > self.last_checked && self.last_checked > 0 {
            self.largest_step = self.largest_step.max(used - self.last_checked);
        }
        self.last_checked = used;
        if self.cfg.auto_compact && used >= threshold && !self.state.messages.is_empty() {
            if self.apply_held(model, window, continue_work, turn).await {
                return;
            }
            if let Err(e) = self.compact_for_room(false, continue_work, model, cancel, turn).await {
                self.notice(NoticeLevel::Warning, format!("Automatic compaction failed: {e}"));
                // A request over the window would only be refused (or, where the real window is
                // larger, sent past the limit set): KodAct's own note takes the summary's place.
                if e != "interrupted" && used > window {
                    let analysis = self.cut_summary.take();
                    self.compact_without_model("auto", continue_work, model, analysis.as_deref());
                }
            }
        } else if self.cfg.auto_compact && self.cfg.background_summary {
            // One that fell too far behind is replaced by a newer one, written from here.
            let behind = self.held.as_ref().is_some_and(|h| {
                h.at <= self.state.messages.len()
                    && self.estimate_sent(&self.state.messages[h.at..]) > crate::held::tail_limit(window)
            });
            if behind {
                self.held = None;
                self.system_event("summary_ahead_dropped", json!({"reason": "replaced_by_a_newer_one"}));
            }
            self.maybe_start_held(model, used, threshold);
        }
    }

    /// The conversation's size, counted by the endpoint when the estimate comes near the
    /// compaction threshold. The size is the last request's reported usage plus an estimate of
    /// what came since (about four bytes a token), which is off for code, JSON, non-Latin text
    /// and images: too high, it compacts while there was room and the details are lost; too low,
    /// the request is refused as too long first. Near the threshold (four fifths of it and up)
    /// with something estimated in it, the endpoint counts the next request exactly where it
    /// can (the Messages API, Gemini); the count also becomes the size later steps build on.
    /// An endpoint that can't count (chat completions) keeps the estimate, with no extra call.
    async fn counted_near(&mut self, model: &str, used: u64, threshold: u64) -> u64 {
        let estimated = self.state.counted < self.state.messages.len() || self.state.context_tokens == 0;
        if !self.cfg.auto_compact || !estimated || used < threshold / 5 * 4 || self.state.messages.is_empty() {
            return used;
        }
        let request = self.build_request(model);
        let provider = kodact_api::serving(&self.shared.provider, model);
        match tokio::time::timeout(COUNT_WAIT, provider.count_tokens(&request)).await {
            Ok(Some(n)) if n > 0 => {
                self.system_event("context_counted", json!({"estimated": used, "counted": n}));
                self.state.context_tokens = n;
                self.state.counted = self.state.messages.len();
                n
            }
            _ => used,
        }
    }

    /// Start a summary ahead when the conversation is within the lead of the threshold.
    fn maybe_start_held(&mut self, model: &str, used: u64, threshold: u64) {
        if self.cfg.auto_compact
            && self.cfg.background_summary
            && used + crate::held::lead(threshold, self.largest_step) >= threshold
            && self.held.is_none()
            && self.held_failures < 2
            && !self.state.messages.is_empty()
            // A PreCompact hook adds to the summary's instructions when compaction happens.
            && !self.shared.hooks.enabled_for(HookEvent::PreCompact)
        {
            self.start_held(model);
        }
    }

    /// Start writing the summary of the conversation as it stands (see `crate::held`).
    fn start_held(&mut self, model: &str) {
        let writer = self.summary_writer(model).unwrap_or_else(|| model.to_string());
        let mut req = self.build_request(&writer);
        let ask = ContentBlock::text(kodact_compact::summary_instruction_for(None, self.reasons()));
        match req.messages.last_mut() {
            Some(last) if last.role == kodact_types::Role::User => last.content.push(ask),
            _ => req.messages.push(Message::user(vec![ask])),
        }
        req.tool_choice = Some(json!({"type": "none"}));
        req.output_config = req.output_config.map(|mut oc| {
            if let Some(o) = oc.as_object_mut() {
                o.remove("format");
            }
            oc
        });
        self.summary_effort(&mut req);
        let at = self.state.messages.len();
        let cancel = CancellationToken::new();
        let task = tokio::spawn(crate::held::write(self.shared.provider.clone(), req, cancel.clone()));
        self.held = Some(crate::held::HeldSummary {
            at,
            anchor: at.checked_sub(1).and_then(|i| self.state.uuids.get(i)).cloned(),
            model: model.to_string(),
            writer,
            task: Some(task),
            cancel,
        });
        self.system_event("summary_ahead", json!({"messages": at, "contextTokens": self.projected_context_tokens()}));
    }

    /// Compaction is due: apply the held summary if there is one for this conversation and
    /// model and it still covers enough of it. False when there is none to apply, and the
    /// summary is written now as before.
    async fn apply_held(&mut self, model: &str, window: u64, continue_work: bool, turn: &mut TurnAcc) -> bool {
        let Some(held) = self.held.take() else { return false };
        let len = self.state.messages.len();
        let same = held.model == model
            && held.at > 0
            && held.at <= len
            && self.state.uuids.get(held.at - 1) == held.anchor.as_ref();
        if !same {
            self.system_event("summary_ahead_dropped", json!({"reason": "conversation_changed"}));
            return false;
        }
        let tail = self.estimate_sent(&self.state.messages[held.at..]);
        if tail > crate::held::tail_limit(window) {
            self.system_event(
                "summary_ahead_dropped",
                json!({"reason": "too_far_behind", "tailTokens": tail, "limit": crate::held::tail_limit(window)}),
            );
            return false;
        }
        let at = held.at;
        let writer = held.writer.clone();
        let t0 = Instant::now();
        let outcome = held.take().await;
        turn.api_ms += t0.elapsed().as_millis() as u64;
        match outcome {
            Ok((summary, usage)) => {
                self.record_usage(&writer, &usage, turn);
                if summary.is_empty() {
                    self.held_failures += 1;
                    self.system_event("summary_ahead_failed", json!({"reason": "empty_summary"}));
                    return false;
                }
                self.install_with_tail("auto", summary, at, continue_work, model, "summary_ahead_applied");
                true
            }
            Err(reason) => {
                self.held_failures += 1;
                self.system_event("summary_ahead_failed", json!({"reason": reason}));
                false
            }
        }
    }

    /// Where the most recent complete steps that fit in `budget` tokens start: the index of an
    /// assistant message, so each kept tool call keeps its result and the summary (a user
    /// message) is followed by the model's turn. `None` when no step fits, or when the cut would
    /// keep everything.
    fn recent_cut(&self, budget: u64) -> Option<usize> {
        let msgs = &self.state.messages;
        let mut used = 0u64;
        let mut cut = None;
        for i in (1..msgs.len()).rev() {
            used += kodact_compact::estimate_tokens(std::slice::from_ref(&msgs[i]));
            if used > budget {
                break;
            }
            if msgs[i].role == kodact_types::Role::Assistant {
                cut = Some(i);
            }
        }
        cut
    }

    /// Replace `state.messages[..at]` with `summary` and keep the messages after it word for
    /// word. Their reasoning is left out: it was written about the part now replaced, and a
    /// provider that checks reasoning against what came before it would refuse it. `event` names
    /// the system event that records it.
    fn install_with_tail(
        &mut self,
        trigger: &str,
        summary: String,
        at: usize,
        continue_work: bool,
        model: &str,
        event: &str,
    ) -> CompactInfo {
        let pre_tokens = self.projected_context_tokens();
        let tail = self.state.messages.split_off(at);
        let tail_uuids = self.state.uuids.split_off(at);
        let tail_ids: HashSet<String> = tail
            .iter()
            .flat_map(|m| m.content.iter())
            .filter_map(|b| match b {
                ContentBlock::ToolResult { tool_use_id, .. } => Some(tool_use_id.clone()),
                _ => None,
            })
            .collect();
        let cleared: Vec<String> =
            self.state.microcompacted.iter().filter(|id| tail_ids.contains(*id)).cloned().collect();
        let info = self.install_summary_from(pre_tokens, trigger, summary, continue_work, model);
        for (uuid, mut msg) in tail_uuids.into_iter().zip(tail) {
            msg.content.retain(|b| !matches!(b, ContentBlock::Thinking { .. } | ContentBlock::RedactedThinking { .. }));
            if msg.content.is_empty() {
                continue;
            }
            self.shared.transcript.rewrite(&uuid, &msg, self.state.meta.contains(&uuid));
            self.state.uuids.push(uuid);
            self.state.messages.push(msg);
        }
        self.state.microcompacted.extend(cleared);
        self.state.context_tokens = self.estimate_sent(&self.state.messages);
        self.state.counted = self.state.messages.len();
        self.system_event(event, json!({"keptMessages": self.state.messages.len() - 1}));
        info
    }

    /// The model that writes this compaction's summary when `compaction.model` names one other
    /// than the session's `model`; `None` when the session's own model writes it.
    fn summary_writer(&self, model: &str) -> Option<String> {
        self.cfg.summary_model.clone().filter(|m| !m.trim().is_empty() && !same_model(m, model))
    }

    /// Summarize the conversation now (`/compact [instructions]`).
    pub async fn compact(&mut self, instructions: Option<&str>) -> Result<CompactInfo, String> {
        self.adopt_model();
        let cancel = self.new_turn_token();
        let model = self.handle.model();
        let mut turn = TurnAcc::default();
        // `compaction.model` writes it first; a summary it can't write, the session's model does.
        if let Some(writer) = self.summary_writer(&model) {
            let r = self.compact_inner(instructions, None, "manual", false, &model, &writer, &cancel, &mut turn).await;
            if r.is_ok() || matches!(&r, Err(e) if e == "interrupted") {
                return r;
            }
        }
        self.compact_inner(instructions, None, "manual", false, &model, &model, &cancel, &mut turn).await
    }

    /// Compact to make room: the conversation is nearly full, or (`overflowed`) no longer fits.
    /// A failed summary is never sent again unchanged: it gets one corrected try, then KodAct's
    /// own note stands in. An automatic attempt used to be repeated, the same, before every later
    /// request (9ef0955: seven empty summaries in a row, 140k tokens, about
    /// half of the run's 30 minutes). Nearly full, only an empty summary gets this (an API error
    /// may pass, and the conversation still fits); once it no longer fits, any failure but an
    /// interruption does, since the run can't go on without it.
    async fn compact_for_room(
        &mut self,
        overflowed: bool,
        continue_work: bool,
        model: &str,
        cancel: &CancellationToken,
        turn: &mut TurnAcc,
    ) -> Result<CompactInfo, String> {
        let again = |r: &Result<CompactInfo, String>| matches!(r, Err(e) if e != "interrupted" && (overflowed || e == EMPTY_SUMMARY));
        // `compaction.model`: another model writes the summary first. One it can't write (cut off,
        // refused, unreachable) costs that one call, and the session's model writes it as before.
        if let Some(writer) = self.summary_writer(model) {
            self.cut_summary = None;
            let r = self.compact_inner(None, None, "auto", continue_work, model, &writer, cancel, turn).await;
            if r.is_ok() || matches!(&r, Err(e) if e == "interrupted") {
                return r;
            }
        }
        self.cut_summary = None;
        let mut compacted = self.compact_inner(None, None, "auto", continue_work, model, model, cancel, turn).await;
        // Cut off at the output cap while still analyzing: the conversation again would only be
        // analyzed again, so the second try summarizes from that analysis instead.
        let analysis = self.cut_summary.take();
        if again(&compacted) {
            let notes = analysis.as_deref().map(|a| self.summary_notes(a, model));
            compacted = self
                .compact_inner(Some(SUMMARY_RETRY), notes.as_deref(), "auto", continue_work, model, model, cancel, turn)
                .await;
        }
        let analysis = analysis.or_else(|| self.cut_summary.take());
        if again(&compacted) {
            compacted = Ok(self.compact_without_model("auto", continue_work, model, analysis.as_deref()));
        }
        compacted
    }

    /// Summarize the conversation and put the summary in its place. With `notes`, the request
    /// carries those notes instead of the conversation (`summary_notes`: the model's own analysis
    /// from an attempt the output cap cut off). `writer` writes the summary: the session's
    /// `model`, or `compaction.model`; the request is built, priced and sized for it, while the
    /// summary is installed for the session's model.
    #[allow(clippy::too_many_arguments)]
    async fn compact_inner(
        &mut self,
        instructions: Option<&str>,
        notes: Option<&str>,
        trigger: &str,
        continue_work: bool,
        model: &str,
        writer: &str,
        cancel: &CancellationToken,
        turn: &mut TurnAcc,
    ) -> Result<CompactInfo, String> {
        // The writer, named in a failure's event only when it isn't the session's model.
        let other = (writer != model).then_some(writer);
        if self.state.messages.is_empty() {
            return Err("nothing to compact yet".into());
        }
        tracing::debug!(trigger, context_tokens = self.state.context_tokens, "compacting");
        let o = self
            .shared
            .hooks
            .run(
                HookEvent::PreCompact,
                Some(trigger),
                self.mode_str(),
                json!({"trigger": trigger, "custom_instructions": instructions.unwrap_or("")}),
                cancel,
            )
            .await;
        for m in o.user_messages.iter().chain(o.blocked.iter()) {
            self.notice(NoticeLevel::Warning, m.clone());
        }
        let mut extra = instructions.map(str::to_string).unwrap_or_default();
        for c in &o.additional_context {
            extra.push('\n');
            extra.push_str(c);
        }
        let mut req = self.build_request(writer);
        if let Some(n) = notes {
            req.messages = vec![Message::user(vec![ContentBlock::text(n)])];
        }
        let ask = ContentBlock::text(kodact_compact::summary_instruction_for(
            Some(extra.as_str()).filter(|e| !e.trim().is_empty()),
            self.reasons(),
        ));
        match req.messages.last_mut() {
            Some(last) if last.role == kodact_types::Role::User => last.content.push(ask),
            _ => req.messages.push(Message::user(vec![ask])),
        }
        req.tool_choice = Some(json!({"type": "none"}));
        req.output_config = req.output_config.map(|mut oc| {
            if let Some(o) = oc.as_object_mut() {
                o.remove("format");
            }
            oc
        });
        self.summary_effort(&mut req);
        // The summary gets a reply's whole output budget: a model that reasons spends its
        // reasoning from the same budget before writing the summary. At 20k, a run
        // (9ef0955) reasoned to the limit and wrote nothing seven times in a row, and five of the
        // eight summaries that did come back that run used 18k to 20k.
        let sent = req.max_tokens;
        let t0 = Instant::now();
        // Retried as a model call is (field test M6: both summaries failed on the first 429, and
        // the oversized request then went out). A refusal for length is not retried here: it is
        // answered below, by a smaller request.
        let mut retries = 0u32;
        let outcome = loop {
            let outcome = self.stream_inner(req.clone(), cancel, false, false, None).await;
            let StreamOutcome::Failed(e) = &outcome else { break outcome };
            if e.is_prompt_too_long() {
                break outcome;
            }
            let Some(wait) = self.api_retry_wait(e, retries) else { break outcome };
            retries += 1;
            self.notice(
                NoticeLevel::Warning,
                format!(
                    "API Error while summarizing: {e}. Retrying in {}s (attempt {retries}).",
                    wait.as_secs_f64().ceil() as u64
                ),
            );
            let status = match e {
                ApiError::Http { status, .. } => json!(status),
                _ => Value::Null,
            };
            self.system_event(
                "api_retry",
                json!({"attempt": retries, "max_retries": self.api_retry_cap(),
                       "retry_delay_ms": wait.as_millis() as u64, "error_status": status,
                       "error": e.to_string(), "compaction": true}),
            );
            tokio::select! {
                _ = cancel.cancelled() => return Err("interrupted".into()),
                _ = tokio::time::sleep(wait) => {}
            }
        };
        turn.api_ms += t0.elapsed().as_millis() as u64;
        let msg = match outcome {
            StreamOutcome::Done(m) => m,
            // Summaries are never time-boxed (`None` above): the last case can't happen here.
            StreamOutcome::Interrupted(_) | StreamOutcome::Repeating(_) | StreamOutcome::TimeBoxed(..) => {
                return Err("interrupted".into())
            }
            StreamOutcome::Failed(e) => {
                let reason = e.to_string();
                self.record_compact_failure(trigger, &reason, None, other);
                // The next attempt, sized to the window it states or with half the reply.
                if !self.learn_from_refusal(writer, &e, false) {
                    self.shrink_reply(writer, &e, sent);
                }
                return Err(reason);
            }
        };
        self.record_usage(writer, &msg.usage.clone(), turn);
        let summary = kodact_compact::extract_summary(&msg.to_message().text());
        if summary.is_empty() {
            self.record_compact_failure(trigger, "empty_summary", Some(&msg), other);
            // All the output went to analysis, and the cap stopped it: keep that analysis.
            if msg.stop_reason == Some(kodact_types::StopReason::MaxTokens) {
                let reasoning: String = msg
                    .to_message()
                    .content
                    .iter()
                    .filter_map(|b| match b {
                        ContentBlock::Thinking { thinking, .. } => Some(thinking.as_str()),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join("\n\n");
                if !reasoning.trim().is_empty() {
                    self.cut_summary = Some(reasoning);
                }
            }
            return Err(EMPTY_SUMMARY.into());
        }
        // `compaction.keepRecent`: the latest steps stay as they were, after the summary.
        if self.cfg.keep_recent && trigger == "auto" {
            if let Some(at) = self.recent_cut(self.compact_window(model) / 10) {
                return Ok(self.install_with_tail(trigger, summary, at, continue_work, model, "recent_kept"));
            }
        }
        Ok(self.install_summary(trigger, summary, continue_work, model))
    }

    /// The second summary attempt's conversation, after the first reached the output cap still
    /// analyzing: not the conversation again, which was only analyzed again (2026-11-17,
    /// quick-thinking, a 100k window: all 34 empty summaries were cut off this way, 20k to 32k
    /// tokens of reasoning each, and most second tries the same, 10 to 15 minutes lost each
    /// time), but the model's own analysis of it, sized to the window. The person's requests go
    /// with the summary word for word in any case (`install_summary`).
    fn summary_notes(&self, analysis: &str, model: &str) -> String {
        let cap = u64::from(self.output_cap.unwrap_or_else(|| self.base_output_cap(model)));
        // Half of what the reply leaves of the window: the system prompt and the tools take the rest.
        let room = self.context_window(model).saturating_sub(cap) / 2;
        let room = usize::try_from(room.saturating_mul(kodact_compact::BYTES_PER_TOKEN as u64)).unwrap_or(usize::MAX);
        format!(
            "Your previous attempt returned no summary: it reached the output limit while you were still \
             analyzing the conversation. The conversation is not repeated here. This is your analysis of it, \
             as far as it went:\n\n<earlier_analysis>\n{}\n</earlier_analysis>\n\nWrite the summary from it now, \
             in the format below. Do not analyze the conversation again.",
            handback::fitted(analysis, room.max(4_000))
        )
    }

    /// The person's requests carried through compactions, oldest first.
    pub fn carried_requests(&self) -> &[String] {
        &self.carried_requests
    }

    /// Replace the conversation with `summary` (a full compaction). The person's requests go
    /// with it word for word, whatever the summary kept: a summary that lost the task left a
    /// model rebuilding it from the last step it was on (090446d). The
    /// requests are recorded (`system/requests`) so a resumed session carries them on too.
    fn install_summary(&mut self, trigger: &str, summary: String, continue_work: bool, model: &str) -> CompactInfo {
        let pre_tokens = self.projected_context_tokens();
        self.install_summary_from(pre_tokens, trigger, summary, continue_work, model)
    }

    /// [`Self::install_summary`], for a conversation that was `pre_tokens` before it.
    fn install_summary_from(
        &mut self,
        pre_tokens: u64,
        trigger: &str,
        summary: String,
        continue_work: bool,
        model: &str,
    ) -> CompactInfo {
        // A summary written ahead covers a conversation that is gone now.
        self.held = None;
        self.held_failures = 0;
        self.last_checked = 0;
        let mut requests = std::mem::take(&mut self.carried_requests);
        requests.extend(self.prompt_points().into_iter().map(|p| p.text));
        self.shared.transcript.append_compact_boundary(json!({"trigger": trigger, "preTokens": pre_tokens}));
        self.emit(EngineEvent::System {
            subtype: "compact_boundary".into(),
            data: json!({"compact_metadata": {"trigger": trigger, "pre_tokens": pre_tokens}}),
        });
        self.state.messages.clear();
        self.state.uuids.clear();
        self.state.microcompacted.clear();
        let context: Vec<String> = self
            .session_context
            .iter()
            .cloned()
            .chain(self.plan_context())
            .chain(self.files_context())
            .chain(self.notes_context(self.compact_window(model)))
            .chain(self.handle.skills_context())
            .collect();
        let context = (!context.is_empty()).then(|| context.join("\n\n"));
        let block = kodact_compact::requests_block(&requests, request_budget(self.compact_window(model)));
        let first = kodact_compact::summary_message(&summary, context.as_deref(), block.as_deref(), continue_work);
        self.push_user(first, true, None, false);
        if !requests.is_empty() {
            self.shared.transcript.append_system("requests", json!({"requests": requests}));
        }
        self.carried_requests = requests;
        let todos = self.shared.tool_ctx.todos.lock().unwrap().clone();
        if !todos.is_empty() {
            self.shared.transcript.append_system("todos", json!({"todos": todos}));
        }
        self.state.context_tokens = kodact_compact::estimate_tokens(&self.state.messages);
        self.state.counted = self.state.messages.len();
        self.reply_shrink = None;
        self.forget_seen_results();
        CompactInfo { trigger: trigger.into(), pre_tokens, summary }
    }

    /// A refusal for length that states the model's window: use it from now on, for every request
    /// to `model` (reply budgets, compaction). `measured` is set when the refused request carried
    /// the whole conversation, so the prompt size it states is the conversation's. True when the
    /// window KodAct used was wrong, so the request is worth sending again, sized to fit, before
    /// anything is compacted. Any window is taken as stated, small or large.
    fn learn_from_refusal(&mut self, model: &str, e: &ApiError, measured: bool) -> bool {
        let reported = e.reported_limits();
        if measured {
            if let Some(p) = reported.prompt {
                self.state.context_tokens = p;
                self.state.counted = self.state.messages.len();
            }
        }
        let Some(window) = reported.window else { return false };
        if !kodact_api::models::reported_window(model, window) {
            return false;
        }
        self.system_event(
            "context_window_learned",
            json!({"model": model, "window": window, "prompt": reported.prompt}),
        );
        self.notice(
            NoticeLevel::Warning,
            format!("{model}'s endpoint gives its context window as {window} tokens: using it from now on."),
        );
        // Sending it again only helps when the prompt itself fits, with room for a reply.
        reported.prompt.is_none_or(|p| p.saturating_add(u64::from(MIN_REPLY)) <= window)
    }

    /// A refusal that states the most output a request to `model` may ask for: use it from now
    /// on, for every request (the endpoint's word, like its model list). True when the request
    /// asked for more than that, so it is worth sending again, sized to it. Seen on endpoints that
    /// cap replies below KodAct's default: every request was refused and the session ended there.
    fn learn_output_limit(&mut self, model: &str, e: &ApiError, sent: u32) -> bool {
        let Some(limit) = e.reported_max_output() else { return false };
        if limit >= sent || !kodact_api::models::reported_max_output(model, limit) {
            return false;
        }
        self.output_cap = self.output_cap.map(|c| c.min(limit));
        self.system_event("output_limit_learned", json!({"model": model, "max_output": limit, "asked": sent}));
        self.notice(
            NoticeLevel::Warning,
            format!("{model}'s endpoint allows at most {limit} output tokens a reply: using that from now on."),
        );
        true
    }

    /// A summary asks for the lowest reasoning level. Summarizing is reading and writing down, not
    /// solving; at full depth a reasoning model could spend the whole budget thinking and return
    /// no summary (on a 100,000-token model, 2026-11-10: two summaries in a row of 32,000 tokens
    /// of reasoning each, minutes apiece). Wherever a level is sent already, and always to an
    /// OpenAI-compatible endpoint, which takes it as `reasoning_effort` (one that takes other
    /// levels gets its closest; one that takes none, the request again without it). Elsewhere
    /// the request is as before.
    fn summary_effort(&self, req: &mut MessagesRequest) {
        let has_level = req.output_config.as_ref().is_some_and(|c| c.get("effort").is_some());
        if has_level || self.shared.provider.name() == "openai" {
            let oc = req.output_config.get_or_insert_with(|| json!({}));
            oc["effort"] = json!("low");
        }
    }

    /// How long the next reply may think before the time-box stops it: a few times this run's
    /// usual reply (the middle one, so one odd reply doesn't skew it), never under the floor;
    /// with a time limit, no more than a quarter of the time left (and at least 30 seconds).
    /// From the run's own pace, so a fast model and a slow one each get a fitting limit.
    pub fn thinking_limit(&self) -> Duration {
        let floor = self.cfg.time_box_floor;
        let mut recent: Vec<f64> = self.reply_secs.iter().rev().take(20).copied().collect();
        recent.sort_by(|a, b| a.total_cmp(b));
        let usual = recent.get(recent.len() / 2).map(|s| Duration::from_secs_f64(*s));
        let mut limit = usual.map_or(floor, |u| (u * TIME_BOX_FACTOR).max(floor));
        if let Some(t) = &self.cfg.time_limit {
            limit = limit.min((t.remaining() / 4).max(floor.min(Duration::from_secs(30))));
        }
        limit
    }

    /// Count a step for the adaptive level, and say when it changes.
    fn effort_step(&mut self, step: crate::effort_loop::Step) {
        let Some(l) = self.effort_loop.as_mut() else { return };
        if let Some((from, to, why)) = l.record(step) {
            self.system_event(
                "nudge",
                json!({"kind": crate::nudges::Nudge::AdaptiveEffort.as_str(), "from": from, "to": to, "why": why}),
            );
            self.notice(NoticeLevel::Info, format!("Reasoning effort {from} → {to}: {why}."));
        }
    }

    /// A refusal for length whose prompt fits the model's window, with room for a reply: the reply
    /// asked for was what didn't fit. The prompt was larger than KodAct's estimate (a tool result
    /// that tokenizes densely), or the server states only a lower bound: vLLM's "your prompt
    /// contains at least N input tokens" is the window less the reply asked for, plus one,
    /// whatever the prompt's size, so a budget sized to N is refused again by the same margin. The
    /// next request asks for half the reply (at least [`MIN_REPLY`]), before anything is compacted:
    /// path-tracing (2026-11-10) asked 28,537 tokens on a prompt "at least 71,464" in a 100,000
    /// window, and the run ended there. True when it shrank, so the request is worth sending again.
    fn shrink_reply(&mut self, model: &str, e: &ApiError, sent: u32) -> bool {
        // A refusal because the prompt leaves no room for any reply is cured by a shorter
        // conversation only: asking for less changes nothing, and each try costs a request.
        if !e.is_prompt_too_long() || e.leaves_no_room() || sent <= MIN_REPLY {
            return false;
        }
        let reported = e.reported_limits();
        let window = reported.window.unwrap_or_else(|| kodact_api::models::model_info_or_default(model).context_window);
        let prompt = reported.prompt.unwrap_or_else(|| self.projected_context_tokens());
        if prompt.saturating_add(u64::from(MIN_REPLY)) > window {
            return false;
        }
        let to = (sent / 2).max(MIN_REPLY);
        self.reply_shrink = Some(self.reply_shrink.map_or(to, |s| s.min(to)));
        self.system_event(
            "reply_shrunk",
            json!({"model": model, "from": sent, "to": to, "window": window, "prompt": prompt}),
        );
        true
    }

    /// A summary attempt that failed, recorded as `system/compact_failed`: why, and what the reply
    /// looked like. The attempt isn't part of the conversation, so without this a failure can't be
    /// told apart afterwards (a reply that reasoned until its limit and wrote nothing, or an error).
    fn record_compact_failure(&self, trigger: &str, reason: &str, reply: Option<&ApiMessage>, writer: Option<&str>) {
        let mut data = json!({"trigger": trigger, "reason": reason});
        // `compaction.model` wrote it: the session's model writes it next.
        if let Some(w) = writer {
            data["model"] = json!(w);
        }
        if let Some(m) = reply {
            let msg = m.to_message();
            let reasoned = msg
                .content
                .iter()
                .any(|b| matches!(b, ContentBlock::Thinking { .. } | ContentBlock::RedactedThinking { .. }));
            data["stop_reason"] = json!(m.stop_reason);
            data["output_tokens"] = json!(m.usage.output_tokens);
            data["reasoning_only"] = json!(reasoned && msg.text().trim().is_empty());
        }
        self.system_event("compact_failed", data);
    }

    /// Compaction without the model, for when two summary attempts failed: a note of what KodAct
    /// itself knows (the person's requests, the files changed, the task list, the last thing the
    /// model said) stands in for the model's summary. Less detail, but the run goes on, instead of
    /// ending or paying for another attempt before every request.
    /// `analysis`: a summary attempt's reasoning that the output cap cut off, the richest account
    /// of the conversation left; kept as far as a twentieth of the window holds.
    fn compact_without_model(
        &mut self,
        trigger: &str,
        continue_work: bool,
        model: &str,
        analysis: Option<&str>,
    ) -> CompactInfo {
        let clip = |t: &str, max: usize| {
            let t = t.trim();
            if t.chars().count() > max {
                format!("{}…", t.chars().take(max).collect::<String>())
            } else {
                t.to_string()
            }
        };
        let points = self.prompt_points();
        // The person's requests come with every summary, this note included (install_summary).
        let mut note = String::from(
            "The conversation could not be summarized, so this note was written without the model: earlier \
             messages are gone. Re-read any file you need before you change it.\n",
        );
        let changed = points.first().map(|p| p.changed_files.clone()).unwrap_or_default();
        if !changed.is_empty() {
            note.push_str("\nFiles changed in this session:\n");
            for f in &changed {
                note.push_str(&format!("- {}\n", f.display()));
            }
        }
        let todos: Vec<String> = self
            .shared
            .tool_ctx
            .todos
            .lock()
            .unwrap()
            .iter()
            .filter_map(|t| {
                let status = t.get("status").and_then(Value::as_str).unwrap_or("pending");
                let content = t.get("content").and_then(Value::as_str).unwrap_or("");
                (!content.is_empty()).then(|| format!("[{status}] {content}"))
            })
            .collect();
        if !todos.is_empty() {
            note.push_str("\nTask list:\n");
            for t in &todos {
                note.push_str(&format!("- {t}\n"));
            }
        }
        let last = self.state.messages.iter().rev().find_map(|m| {
            let t = m.text();
            (m.role == kodact_types::Role::Assistant && !t.trim().is_empty()).then_some(t)
        });
        if let Some(t) = last {
            note.push_str(&format!("\nThe last thing you wrote before this:\n{}\n", clip(&t, 2_000)));
        }
        if let Some(a) = analysis.filter(|a| !a.trim().is_empty()) {
            let room = self.context_window(model) / 20;
            let room = usize::try_from(room.saturating_mul(kodact_compact::BYTES_PER_TOKEN as u64))
                .unwrap_or(usize::MAX)
                .clamp(4_000, 40_000);
            note.push_str(&format!(
                "\nYour analysis of the conversation, from a summary attempt the output limit cut off:\n{}\n",
                handback::fitted(a, room)
            ));
        }
        self.system_event("compact_fallback", json!({"trigger": trigger}));
        self.install_summary(trigger, note, continue_work, model)
    }

    /// The person's prompts, oldest first: user messages with text that are
    /// neither tool results nor only system reminders.
    pub fn prompt_points(&self) -> Vec<PromptPoint> {
        let mut out = vec![];
        for (i, m) in self.state.messages.iter().enumerate() {
            if m.role != kodact_types::Role::User
                || m.content.iter().any(|b| matches!(b, ContentBlock::ToolResult { .. }))
            {
                continue;
            }
            let uuid = self.state.uuids.get(i).cloned().unwrap_or_default();
            if self.state.meta.contains(&uuid) {
                continue;
            }
            let Some(text) =
                m.content.iter().filter_map(|b| b.as_text()).find(|t| !t.trim_start().starts_with("<system-reminder>"))
            else {
                continue;
            };
            out.push(PromptPoint {
                index: i,
                changed_files: self
                    .checkpoint_turn(i)
                    .map(|t| self.shared.history.changed_since(t))
                    .unwrap_or_default(),
                uuid,
                text: text.trim().to_string(),
            });
        }
        out
    }

    /// The conversation as a person would read it back, oldest first: every
    /// message but the ones the harness added for the model alone (meta
    /// messages), with system reminders left out of the person's prompts. A UI
    /// redraws from this when the conversation is replaced (`/resume`,
    /// `/rewind`) or was loaded at start (`--resume`).
    pub fn shown_messages(&self) -> Vec<Message> {
        let reminder = |b: &ContentBlock| b.as_text().is_some_and(|t| t.trim_start().starts_with("<system-reminder>"));
        let mut out = vec![];
        for (i, m) in self.state.messages.iter().enumerate() {
            if self.state.uuids.get(i).is_some_and(|u| self.state.meta.contains(u)) {
                continue;
            }
            let content: Vec<ContentBlock> = if m.role == kodact_types::Role::User {
                m.content.iter().filter(|b| !reminder(b)).cloned().collect()
            } else {
                m.content.clone()
            };
            if !content.is_empty() {
                out.push(Message { role: m.role, content });
            }
        }
        out
    }

    /// `/rewind`: drop the conversation from the message at `index` on (a
    /// prompt point). The transcript branches from the message before it.
    pub fn rewind_conversation(&mut self, index: usize) -> Result<(), String> {
        if index >= self.state.messages.len() {
            return Err("no such message".into());
        }
        let to = self.state.uuids.get(index).cloned();
        self.state.messages.truncate(index);
        self.state.uuids.truncate(index);
        self.state.context_tokens = self.estimate_sent(&self.state.messages);
        self.state.counted = self.state.messages.len();
        self.forget_seen_results();
        self.shared.transcript.set_leaf(self.state.uuids.last().cloned());
        self.shared.transcript.append_system("rewind", json!({"to": to}));
        self.settle_after_rewrite();
        Ok(())
    }

    /// After the conversation was cut or rewritten: keep what the transcript
    /// would rebuild on resume in step with memory. Cleared tool results that
    /// are still in the conversation are recorded again on the new chain, and
    /// the task list is the last TodoWrite's that remains.
    fn settle_after_rewrite(&mut self) {
        let present: HashSet<String> = self
            .state
            .messages
            .iter()
            .flat_map(|m| m.tool_uses().map(|(id, _, _)| id.to_string()).collect::<Vec<_>>())
            .collect();
        self.state.microcompacted.retain(|id| present.contains(id));
        if !self.state.microcompacted.is_empty() {
            let mut ids: Vec<&String> = self.state.microcompacted.iter().collect();
            ids.sort();
            self.shared.transcript.append_system("microcompact", json!({"toolUseIds": ids}));
        }
        let todos = self.state.messages.iter().rev().flat_map(|m| m.tool_uses().collect::<Vec<_>>()).find_map(
            |(_, name, input)| {
                (name == "TodoWrite").then(|| input.get("todos").and_then(Value::as_array).cloned()).flatten()
            },
        );
        // The task tools' calls don't hold the whole list: it stays as it is.
        if todos.is_some() || self.shared.tools.get("TaskCreate").is_none() {
            *self.shared.tool_ctx.todos.lock().unwrap() = todos.unwrap_or_default();
        }
    }

    /// `/rewind` with code: restore files to how they were before the prompt at `index`.
    pub fn rewind_code(&self, index: usize) -> Result<kodact_session::RewindPlan, String> {
        if index >= self.state.uuids.len() {
            return Err("no such message".into());
        }
        match self.checkpoint_turn(index) {
            Some(turn) => self.shared.history.rewind(turn, false),
            None => Ok(kodact_session::RewindPlan::default()),
        }
    }

    /// The first checkpointed user turn at or after message `index`: a message
    /// that started no turn of its own (a `!command` note) rewinds the turns after it.
    fn checkpoint_turn(&self, index: usize) -> Option<&String> {
        self.state.uuids.iter().skip(index).find(|u| self.shared.history.knows(u))
    }

    /// `/rewind` summarize: replace messages `from..to` (prompt boundaries, or
    /// the end) with a summary, keeping the messages around them.
    pub async fn summarize_range(
        &mut self,
        from: usize,
        to: usize,
        instructions: Option<&str>,
    ) -> Result<CompactInfo, String> {
        let len = self.state.messages.len();
        if from >= to || to > len {
            return Err("nothing to summarize there".into());
        }
        let model = self.handle.model();
        let cancel = self.new_turn_token();
        // `compaction.model` writes it first; a summary it can't write, the session's model does.
        let writers: Vec<String> = self.summary_writer(&model).into_iter().chain([model.clone()]).collect();
        let mut written = None;
        let mut failure = String::new();
        for writer in &writers {
            let other = (writer != &model).then_some(writer.as_str());
            let mut req = self.build_request(writer);
            let mut slice = normalize(&self.state.messages[from..to], &self.state.microcompacted);
            let ask = ContentBlock::text(kodact_compact::summary_instruction_for(
                instructions.filter(|i| !i.trim().is_empty()),
                self.reasons(),
            ));
            match slice.last_mut() {
                Some(last) if last.role == kodact_types::Role::User => last.content.push(ask),
                _ => slice.push(Message::user(vec![ask])),
            }
            apply_cache_breakpoints(&mut slice);
            req.messages = slice;
            req.tool_choice = Some(json!({"type": "none"}));
            req.output_config = req.output_config.map(|mut oc| {
                if let Some(o) = oc.as_object_mut() {
                    o.remove("format");
                }
                oc
            });
            self.summary_effort(&mut req);
            // A reply's whole output budget, as for a full compaction.
            let msg = match self.stream_inner(req, &cancel, false, false, None).await {
                StreamOutcome::Done(m) => m,
                // Summaries are never time-boxed (`None` above): the last case can't happen here.
                StreamOutcome::Interrupted(_) | StreamOutcome::Repeating(_) | StreamOutcome::TimeBoxed(..) => {
                    return Err("interrupted".into())
                }
                StreamOutcome::Failed(e) => {
                    failure = e.to_string();
                    self.record_compact_failure("partial", &failure, None, other);
                    self.learn_from_refusal(writer, &e, false);
                    continue;
                }
            };
            self.record_usage(writer, &msg.usage.clone(), &mut TurnAcc::default());
            let summary = kodact_compact::extract_summary(&msg.to_message().text());
            if summary.is_empty() {
                self.record_compact_failure("partial", "empty_summary", Some(&msg), other);
                failure = EMPTY_SUMMARY.into();
                continue;
            }
            written = Some(summary);
            break;
        }
        let Some(summary) = written else { return Err(failure) };
        let pre_tokens = self.estimate_sent(&self.state.messages);
        let which = if to == len { "from this point on" } else { "before this point" };
        let note = Message::user_text(format!(
            "<system-reminder>\nThe conversation {which} was summarized at the user's request.\n</system-reminder>\n\n{summary}"
        ));
        let before: Vec<(String, Message)> =
            self.state.uuids[..from].iter().cloned().zip(self.state.messages[..from].iter().cloned()).collect();
        let after: Vec<(String, Message)> =
            self.state.uuids[to..].iter().cloned().zip(self.state.messages[to..].iter().cloned()).collect();
        let t = &self.shared.transcript;
        if to == len {
            // Branch from the last kept message: nothing to copy.
            t.set_leaf(before.last().map(|(u, _)| u.clone()));
        } else {
            t.append_compact_boundary(json!({"trigger": "partial", "preTokens": pre_tokens}));
            for (u, m) in &before {
                t.rewrite(u, m, self.state.meta.contains(u));
            }
        }
        let note_uuid = t.append_user(&note, true, json!({}));
        for (u, m) in &after {
            t.rewrite(u, m, self.state.meta.contains(u));
        }
        self.state.meta.insert(note_uuid.clone());
        let (mut uuids, mut messages): (Vec<String>, Vec<Message>) = before.into_iter().unzip();
        uuids.push(note_uuid);
        messages.push(note);
        let (au, am): (Vec<String>, Vec<Message>) = after.into_iter().unzip();
        uuids.extend(au);
        messages.extend(am);
        self.state.uuids = uuids;
        self.state.messages = messages;
        self.state.context_tokens = self.estimate_sent(&self.state.messages);
        self.state.counted = self.state.messages.len();
        self.forget_seen_results();
        self.settle_after_rewrite();
        Ok(CompactInfo { trigger: "partial".into(), pre_tokens, summary })
    }

    /// `/clear`: forget the conversation (the transcript keeps it before a boundary), the task
    /// list and what was read. Memory files come back with the next prompt.
    pub fn clear(&mut self) {
        self.shared
            .transcript
            .append_compact_boundary(json!({"trigger": "clear", "preTokens": self.state.context_tokens}));
        self.state.messages.clear();
        self.state.uuids.clear();
        self.state.microcompacted.clear();
        self.state.thinking_prefixes.clear();
        self.state.context_tokens = 0;
        self.state.counted = 0;
        self.shared.tool_ctx.todos.lock().unwrap().clear();
        self.carried_requests.clear();
        self.forget_seen_results();
        self.handle.forget_skills();
        self.reattach_context = self.session_context.is_some();
    }

    /// A result for something answered without the model (a local slash command).
    pub fn local_result(&self, text: impl Into<String>, is_error: bool) -> TurnResult {
        TurnResult {
            subtype: if is_error { ResultSubtype::ErrorDuringExecution } else { ResultSubtype::Success },
            is_error,
            result: Some(text.into()),
            stop_reason: None,
            num_turns: 0,
            duration_ms: 0,
            duration_api_ms: 0,
            usage: Usage::default(),
            total_cost_usd: self.state.total_cost_usd,
            model_usage: self.state.model_usage.clone(),
            permission_denials: vec![],
            change_denied: false,
            errors: vec![],
            structured_output: None,
            prompt_blocked: None,
            fatal: false,
            auth_failed: false,
            tool_calls: 0,
            verification: None,
            finish: None,
            missing: vec![],
            missing_described: vec![],
            over_limit: vec![],
        }
    }

    /// Add a sub-agent's spend (`{costUsd, usage, modelUsage}`) to this session: a Task call's as
    /// its result arrives, a subtask's when it is handed back. Budgets include both.
    pub fn record_subagent_usage(&mut self, sub: &Value) {
        let cost = sub.get("costUsd").and_then(Value::as_f64).unwrap_or(0.0);
        self.state.total_cost_usd += cost;
        if let Some(usage) = sub.get("usage").and_then(|u| serde_json::from_value::<Usage>(u.clone()).ok()) {
            self.state.total_usage.add(&usage);
        }
        if let Some(Value::Object(per_model)) = sub.get("modelUsage") {
            for (model, mu) in per_model {
                let e = self.state.model_usage.entry(model.clone()).or_insert_with(|| json!({}));
                for (k, v) in mu.as_object().into_iter().flatten() {
                    let merged = match (e.get(k), v) {
                        // A limit is the model's, not a count: four agents on a 1M-token model
                        // don't make a 4M-token window (field test 2026-12-14).
                        (Some(a), b) if MODEL_LIMIT_KEYS.contains(&k.as_str()) && a.is_u64() && b.is_u64() => {
                            json!(a.as_u64().unwrap_or(0).max(b.as_u64().unwrap_or(0)))
                        }
                        (Some(a), b) if a.is_u64() && b.is_u64() => {
                            json!(a.as_u64().unwrap_or(0) + b.as_u64().unwrap_or(0))
                        }
                        (Some(a), b) if a.is_number() && b.is_number() => {
                            json!(a.as_f64().unwrap_or(0.0) + b.as_f64().unwrap_or(0.0))
                        }
                        (_, b) => b.clone(),
                    };
                    e[k] = merged;
                }
            }
        }
    }

    /// A fresh cancellation token for this turn.
    /// `/btw`: answer a side question with the conversation as context, but no
    /// tools, and without adding to the conversation. Earlier side exchanges
    /// Count a request made beside the conversation (a goal check, a title)
    /// toward the session's cost, without changing the context size.
    pub fn record_side_usage(&mut self, model: &str, usage: &Usage) {
        self.record_usage(model, usage, &mut TurnAcc::default());
    }

    /// ride along. The request keeps the conversation's system prompt and
    /// tools, so the cached prefix is reused; its cost counts toward the session.
    pub async fn side_question(&mut self, question: &str, earlier: &[(String, String)]) -> Result<String, String> {
        let model = self.handle.model();
        self.publish();
        let req = crate::snapshot::side_question_request(
            &self.handle.snapshot(),
            &self.handle.runtime(),
            question,
            earlier,
            None,
        );
        let cancel = self.new_turn_token();
        let msg = kodact_api::complete(self.shared.provider.as_ref(), req, &cancel).await.map_err(|e| match e {
            ApiError::Cancelled => "interrupted".to_string(),
            e => e.describe(),
        })?;
        self.record_usage(&model, &msg.usage, &mut TurnAcc::default());
        let text = msg.to_message().text();
        if text.trim().is_empty() {
            return Err("the model gave no answer".into());
        }
        Ok(text.trim().to_string())
    }

    /// The note that ends a cut turn in the conversation: the time limit, or an interruption.
    fn stop_marker(&self, tools: bool) -> &'static str {
        match (self.time_up.load(std::sync::atomic::Ordering::SeqCst), tools) {
            (true, _) => TIME_UP_MARKER,
            (false, false) => INTERRUPT_MARKER,
            (false, true) => INTERRUPT_MARKER_TOOLS,
        }
    }

    fn new_turn_token(&self) -> CancellationToken {
        let t = CancellationToken::new();
        *self.handle.cancel.lock().unwrap() = t.clone();
        t
    }

    /// Run one user turn to completion. While it runs, a host may send messages for its
    /// next step ([`EngineHandle::steer`]); any it ended before reaching are left for the
    /// host to run next ([`EngineHandle::take_steers`]).
    pub async fn submit(&mut self, prompt: MessageContent) -> TurnResult {
        // The transcript says when a turn is open, so a resume can tell a turn the process
        // died in from one that ended (GOALS pillar 2). Written to the file only: hosts get
        // the turn's `result`.
        if self.cfg.is_subagent {
            self.shared.transcript.append_system("turn_start", json!({}));
            let result = self.run_turn(prompt).await;
            self.shared.transcript.append_system("turn_end", json!({"stop_reason": result.stop_reason}));
            return result;
        }
        self.handle.set_turn_running(true);
        self.shared.transcript.append_system("turn_start", json!({}));
        let mut result = self.run_turn(prompt).await;
        self.shared.transcript.append_system("turn_end", json!({"stop_reason": result.stop_reason}));
        // A turn a hook blocked before it began did nothing to report on.
        if result.prompt_blocked.is_none() {
            result.verification = self.verification_state().await;
            if result.verification.is_some() {
                result.missing = self.watched.still_missing();
                result.missing_described = self.watched.describe_missing(&result.missing);
                result.over_limit = self.named.over_limits(&self.shared.tool_ctx.project_dir);
            }
        }
        self.handle.set_turn_running(false);
        self.handle.end_turn_overrides();
        result
    }

    async fn run_turn(&mut self, prompt: MessageContent) -> TurnResult {
        self.adopt_model();
        let started = Instant::now();
        self.clock_turn_told = 0;
        self.clock_turn_marks = (self.reply_secs.len(), self.lost_reply_secs);
        let cancel = self.new_turn_token();
        // `--max-time` stops the run at its limit: the turn is cancelled as by an interrupt, a
        // model call or a tool in flight included, and `finish` reports the limit. A turn that
        // starts after the limit ends at once.
        let _deadline = self.cfg.time_limit.map(|t| {
            let left = t.remaining();
            if left.is_zero() {
                self.time_up.store(true, std::sync::atomic::Ordering::SeqCst);
                cancel.cancel();
            }
            let (cancel, up) = (cancel.clone(), self.time_up.clone());
            AbortOnDrop(tokio::spawn(async move {
                tokio::time::sleep(left).await;
                up.store(true, std::sync::atomic::Ordering::SeqCst);
                cancel.cancel();
            }))
        });
        let mut turn = TurnAcc::default();
        let mut blocks = prompt.into_blocks();
        // Hooks see the prompt as typed: reminders that ride along with it (`@path` attachments)
        // are left out, unless they are all there is.
        let texts: Vec<&str> = blocks.iter().filter_map(|b| b.as_text()).collect();
        let typed: Vec<&str> =
            texts.iter().copied().filter(|t| !t.trim_start().starts_with("<system-reminder>")).collect();
        let prompt_text = if typed.is_empty() { texts.join("\n") } else { typed.join("\n") };

        // Sub-agents get their context but no session hooks.
        if !self.session_started && self.cfg.is_subagent {
            self.session_started = true;
            if let Some(c) = self.cfg.initial_context.take() {
                blocks.insert(0, ContentBlock::text(format!("<system-reminder>\n{c}\n</system-reminder>")));
            }
        }
        // SessionStart on the first turn of the process.
        if !self.session_started {
            self.session_started = true;
            let o = self
                .shared
                .hooks
                .run(
                    HookEvent::SessionStart,
                    Some(&self.start_source),
                    self.mode_str(),
                    json!({"source": self.start_source}),
                    &cancel,
                )
                .await;
            for m in &o.user_messages {
                self.notice(NoticeLevel::Warning, m.clone());
            }
            let mut context = vec![];
            // A resumed conversation already starts with the memory context.
            if let Some(c) = self.cfg.initial_context.take().filter(|_| self.state.messages.is_empty()) {
                context.push(c);
            }
            // A time-limited run (GOALS pillar 5): the model plans for the deadline from the start.
            if let Some(t) = self.cfg.time_limit {
                context.push(format!(
                    "This run has a time limit (--max-time): {} left. Plan the work to fit: make the essential \
                     change first, check it, and leave time to report. The run is stopped when time is up, and \
                     unfinished work is lost.",
                    about(t.remaining())
                ));
            }
            context.extend(o.additional_context);
            if !context.is_empty() {
                blocks.insert(
                    0,
                    ContentBlock::text(format!("<system-reminder>\n{}\n</system-reminder>", context.join("\n\n"))),
                );
            }
        }

        if std::mem::take(&mut self.reattach_context) {
            if let Some(c) = &self.session_context {
                blocks.insert(0, ContentBlock::text(format!("<system-reminder>\n{c}\n</system-reminder>")));
            }
        }
        // Background commands that exited between turns.
        if let Some(text) = self.background_exits().await {
            blocks.insert(0, ContentBlock::text(text));
        }
        // The permission mode can change between prompts (a host's
        // `set_permission_mode`, shift+tab): tell the model while it plans,
        // when planning ends, or when any mode changes.
        if let Some(note) = self.mode_reminder(false) {
            self.reminders.push(note);
        }
        // The task list as the reference CLI keeps it (`nudges.todoTracking`): empty as a
        // conversation starts, or unused for a while, said with the prompt.
        if let Some(body) = self.todo_note_for_prompt() {
            self.reminders.push(body);
        }
        if !self.reminders.is_empty() && !self.cfg.is_subagent {
            let notes = std::mem::take(&mut self.reminders).join("\n\n");
            blocks.insert(0, ContentBlock::text(format!("<system-reminder>\n{notes}\n</system-reminder>")));
        }

        // UserPromptSubmit (contract C11: exit 2 blocks and erases the prompt). Not for sub-agents.
        let o = if self.cfg.is_subagent {
            kodact_hooks::HookOutcome::default()
        } else {
            self.shared
                .hooks
                .run(HookEvent::UserPromptSubmit, None, self.mode_str(), json!({"prompt": prompt_text}), &cancel)
                .await
        };
        for m in &o.user_messages {
            self.notice(NoticeLevel::Warning, m.clone());
        }
        if let Some(reason) = o.blocked.clone().or_else(|| o.stop.clone()) {
            return self.finish(
                started,
                turn,
                ResultSubtype::Success,
                None,
                Some("prompt_blocked".into()),
                Some(reason),
            );
        }
        if !o.additional_context.is_empty() {
            blocks.push(ContentBlock::text(format!(
                "<system-reminder>\n{}\n</system-reminder>",
                o.additional_context.join("\n")
            )));
        }

        let model0 = self.handle.model();
        self.maybe_compact(&model0, false, &cancel, &mut turn).await;
        let user_msg = Message::user(blocks);
        // Stored under the host's id when it sent one, so its echo matches the row it shows. An
        // id that is not a uuid, or that the conversation already holds, gets a fresh one.
        let host_uuid =
            self.handle.take_prompt_uuid().filter(|u| is_uuid(u) && !self.state.uuids.iter().any(|have| have == u));
        let user_uuid = self.push_user_as(user_msg.clone(), host_uuid);
        self.emit(EngineEvent::PromptAccepted { message: user_msg, uuid: user_uuid.clone() });
        // Sub-agents write into the caller's checkpoint turn, so rewinding the caller undoes them too.
        if !self.cfg.is_subagent {
            self.shared.history.begin_turn(&user_uuid);
        }
        self.verify = Default::default();
        self.guard = Default::default();
        self.named = crate::named::Named::from_request(&prompt_text, &self.shared.tool_ctx.project_dir);
        self.watched = crate::named::Watched::at_start(&self.named, &self.shared.tool_ctx.project_dir);
        self.shell_edit_told = false;
        self.ran_commands.clear();
        self.constraints_told = false;
        self.passing_told = false;
        self.unmet_told = false;
        self.finish_asked = false;
        self.finish_checked = false;
        self.claims_told = false;
        self.turn_request = prompt_text.clone();
        let n = &self.cfg.nudges;
        self.limits = if n.limit_verdicts || n.stale_deliverables {
            crate::limits::Limits::from_request(&prompt_text)
        } else {
            Default::default()
        };
        self.unsaved = None;
        self.stale_told = 0;
        self.stale_end_told = false;
        self.size_told.clear();
        self.output_cap = None;
        self.reply_shrink = None;
        // Each turn starts at the person's level (`high` without one) and adapts from there.
        self.effort_loop = None;
        self.last_thought = 0;
        if self.cfg.reminders && !self.cfg.is_subagent && self.cfg.nudges.adaptive_effort {
            let start = self.handle.runtime.read().unwrap().effort.clone().unwrap_or_else(|| "high".into());
            self.effort_loop = crate::effort_loop::EffortLoop::new(&start);
        }
        if self.verifying() {
            self.refresh_verify_baseline().await;
        }

        let mut model;
        // Set once a fallback took over; it then holds for the rest of the turn (contract C6).
        let mut fallback: Option<String> = None;
        let mut fallbacks = self.cfg.fallback_models.clone().into_iter();
        let mut stop_hook_active = false;
        // `--json-schema` replies sent back for not fitting the schema, this turn.
        let mut schema_retries = 0u32;
        // Compactions for length this turn, and the conversation's length right after the last.
        let mut length_compactions = 0u32;
        let mut compacted_len: Option<usize> = None;
        // A refusal that gave the model's real window: sent again once, sized to it.
        let mut learned_window = false;
        // A refusal that gave the model's reply limit: sent again once, asking no more than that.
        let mut learned_output = false;
        let mut reply_shrinks = 0u32;
        // Replies the thinking time-box stopped in a row.
        let mut time_boxes = 0u32;
        let mut last_text: Option<String> = None;
        let mut continuations = 0;
        let mut reasoning_cutoffs = 0;
        let mut continuing = false;
        let mut budget_warned = false;
        let mut final_warned = false;
        let mut attempt_reminded = false;
        let mut next_step_reminders = 0u32;
        let mut todo_reminders = 0u32;
        let mut background_waits = 0u32;
        let mut background_reminded = false;
        let mut api_retries = 0u32;

        loop {
            if cancel.is_cancelled() {
                self.push_user(Message::user_text(self.stop_marker(false)), true, None, true);
                return self.finish(started, turn, ResultSubtype::Success, last_text, Some("interrupted".into()), None);
            }
            if let Some(max) = self.cfg.max_turns {
                if turn.api_calls >= max {
                    let text = format!("Reached maximum number of turns ({max})");
                    self.notice(NoticeLevel::Error, text.clone());
                    turn.errors.push(text);
                    return self.finish(
                        started,
                        turn,
                        ResultSubtype::ErrorMaxTurns,
                        last_text,
                        Some("max_turns".into()),
                        None,
                    );
                }
            }
            // A host may switch models between calls; a fallback wins for this turn.
            model = fallback.clone().unwrap_or_else(|| self.handle.model());
            if turn.api_calls > 0 {
                self.maybe_compact(&model, true, &cancel, &mut turn).await;
                if let Some(note) = self.mode_reminder(true) {
                    let reminder = format!("<system-reminder>\n{note}\n</system-reminder>");
                    self.push_user(Message::user_text(reminder), true, None, true);
                }
            }
            let mut req = self.build_request(&model);
            self.carry_reasoning_into(&mut req, &model);
            let sent = req.max_tokens;
            tracing::debug!(
                model = %req.model,
                messages = req.messages.len(),
                tools = req.tools.len(),
                max_tokens = req.max_tokens,
                output_config = ?req.output_config,
                speed = ?req.speed,
                context_tokens = self.state.context_tokens,
                "model request"
            );
            let t0 = Instant::now();
            // Watched while this stretch still has reminders to act left: past them, a reply
            // runs to its end and the turn ends as it would have.
            let watch = self.cfg.reminders && reasoning_cutoffs < MAX_REASONING_CUTOFFS;
            let think_until = (self.cfg.reminders
                && !self.cfg.is_subagent
                && self.cfg.nudges.thinking_time_box
                && time_boxes < MAX_TIME_BOXES)
                .then(|| Instant::now() + self.thinking_limit());
            let outcome = self.stream_once(req, &cancel, watch, think_until).await;
            if matches!(outcome, StreamOutcome::Done(_)) {
                self.reply_secs.push(t0.elapsed().as_secs_f64());
            } else if matches!(outcome, StreamOutcome::Failed(_)) && t0.elapsed() >= Duration::from_secs(5) {
                self.lost_reply_secs += t0.elapsed().as_secs_f64();
            }
            turn.api_ms += t0.elapsed().as_millis() as u64;
            match &outcome {
                StreamOutcome::Done(m) => tracing::debug!(
                    ms = t0.elapsed().as_millis() as u64,
                    stop_reason = ?m.stop_reason,
                    input_tokens = m.usage.input_tokens,
                    output_tokens = m.usage.output_tokens,
                    cache_read = m.usage.cache_read_input_tokens,
                    tool_calls = m.content.iter().filter(|b| matches!(b, ContentBlock::ToolUse { .. })).count(),
                    "model response"
                ),
                StreamOutcome::Interrupted(_) => tracing::debug!("model response interrupted"),
                StreamOutcome::Failed(e) => tracing::debug!(error = %e, "model request failed"),
                StreamOutcome::Repeating(r) => tracing::debug!(copies = r.copies, "model response repeating; stopped"),
                StreamOutcome::TimeBoxed(b) => {
                    tracing::debug!(
                        secs = b.took.as_secs(),
                        silent = b.silent.as_secs(),
                        "model response stopped by the time-box"
                    )
                }
            }
            let mut msg = match outcome {
                StreamOutcome::Done(m) => m,
                // Nothing of the reply is kept: it was one passage over and over. The model is
                // told, within the same budget as replies that were all reasoning.
                StreamOutcome::Repeating(r) => {
                    turn.api_calls += 1;
                    reasoning_cutoffs += 1;
                    self.system_event(
                        "act_reminder",
                        json!({"kind": "repeating", "copies": r.copies, "reasoning": r.reasoning}),
                    );
                    self.notice(
                        NoticeLevel::Warning,
                        "The reply was repeating itself: stopped, and the model was told.",
                    );
                    self.push_user(Message::user_text(r.text()), true, None, true);
                    continue;
                }
                // Still all thinking past the time-box: nothing of the reply is kept, its reasoning
                // is handed back, and it counts as thinking that led nowhere for the adaptive level.
                StreamOutcome::TimeBoxed(boxed) => {
                    turn.api_calls += 1;
                    time_boxes += 1;
                    let secs = boxed.took.as_secs();
                    let what = boxed.told();
                    let reasoning = &boxed.reasoning;
                    let h = if reasoning.trim().is_empty() {
                        Handback::plain(format!(
                            "<system-reminder>\n{what} Act on what you have now: take the next concrete step (run a \
                             command, make an edit, or give your answer), then continue from its result.\n</system-reminder>"
                        ))
                    } else {
                        // Not kept in the conversation, whatever the provider: always handed back.
                        self.reasoning_notes(&what, &model, reasoning)
                    };
                    let mut event = h.event(crate::nudges::Nudge::ThinkingTimeBox.as_str());
                    event["secs"] = json!(secs);
                    event["reasoning_secs"] = json!(boxed.reasoned.as_secs());
                    event["silent_secs"] = json!(boxed.silent.as_secs());
                    self.system_event("nudge", event);
                    self.notice(NoticeLevel::Warning, boxed.notice());
                    // A silent endpoint is no sign the reasoning level is too high.
                    if !reasoning.trim().is_empty() {
                        self.effort_step(crate::effort_loop::Step::AllThinking);
                    }
                    self.push_user(Message::user_text(h.text), true, None, true);
                    continue;
                }
                StreamOutcome::Interrupted(partial) => {
                    let mut marker = self.stop_marker(false);
                    if let Some(p) = partial {
                        let ids: Vec<String> = p.to_message().tool_uses().map(|(id, _, _)| id.to_string()).collect();
                        self.push_assistant(p);
                        for id in ids {
                            self.push_user(
                                Message::user(vec![ContentBlock::tool_result(id, kodact_tools::INTERRUPTED, true)]),
                                false,
                                None,
                                true,
                            );
                            marker = self.stop_marker(true);
                        }
                    }
                    self.push_user(Message::user_text(marker), true, None, true);
                    return self.finish(
                        started,
                        turn,
                        ResultSubtype::Success,
                        last_text,
                        Some("interrupted".into()),
                        None,
                    );
                }
                StreamOutcome::Failed(e)
                    if self.last_carried.load(std::sync::atomic::Ordering::Relaxed) && refuses_reasoning(&e) =>
                {
                    self.carry_refused.insert(model.clone());
                    self.system_event(
                        "carry_reasoning",
                        json!({"refused": true, "model": model, "error": e.to_string()}),
                    );
                    self.notice(
                        NoticeLevel::Warning,
                        format!(
                            "The endpoint refused the model's reasoning sent back ({e}); requests to {model} go \
                             without it for the rest of the session."
                        ),
                    );
                    continue;
                }
                StreamOutcome::Failed(e) if !learned_output && self.learn_output_limit(&model, &e, sent) => {
                    learned_output = true;
                    continue;
                }
                StreamOutcome::Failed(e) if !learned_window && self.learn_from_refusal(&model, &e, true) => {
                    learned_window = true;
                    continue;
                }
                StreamOutcome::Failed(e)
                    if reply_shrinks < MAX_REPLY_SHRINKS && self.shrink_reply(&model, &e, sent) =>
                {
                    reply_shrinks += 1;
                    continue;
                }
                StreamOutcome::Failed(e)
                    if e.is_prompt_too_long()
                        && length_compactions < MAX_LENGTH_COMPACTIONS
                        && compacted_len.is_none_or(|n| self.state.messages.len() > n) =>
                {
                    length_compactions += 1;
                    self.notice(
                        NoticeLevel::Warning,
                        "The conversation no longer fits the context window; compacting.",
                    );
                    // Here a failed summary would end the run (4e06b66: one
                    // came back empty, the next attempt worked).
                    let compacted = self.compact_for_room(true, true, &model, &cancel, &mut turn).await;
                    match compacted {
                        Ok(_) => {
                            compacted_len = Some(self.state.messages.len());
                            reply_shrinks = 0;
                            continue;
                        }
                        Err(err) => {
                            let text = format!("API Error: {e} (compaction failed: {err})");
                            self.notice(NoticeLevel::Error, text.clone());
                            turn.errors.push(text.clone());
                            let mut r = self.finish(
                                started,
                                turn,
                                ResultSubtype::ErrorDuringExecution,
                                Some(text),
                                Some("api_error".into()),
                                None,
                            );
                            r.fatal = true;
                            return r;
                        }
                    }
                }
                StreamOutcome::Failed(e) => {
                    // A fallback model is for when this one can't serve the turn: overloaded, gone,
                    // or limited in a way a short wait doesn't lift (a throttle that has been
                    // waited out several times in a row, a wait longer than a retry sleeps, a spent
                    // quota). With no fallback set, each of these goes on as before.
                    let limited = matches!(&e, ApiError::Http { status: 429, .. })
                        && api_retries >= FALLBACK_AFTER_THROTTLES
                        || e.long_wait().is_some()
                        || e.is_quota();
                    let switch = e.is_overloaded() || matches!(&e, ApiError::Http { status: 404, .. }) || limited;
                    if switch {
                        if let Some(next) = fallbacks.next() {
                            self.system_event(
                                "model_fallback",
                                json!({"from": model, "to": next, "reason": e.to_string()}),
                            );
                            self.notice(
                                NoticeLevel::Warning,
                                format!("{model} unavailable ({e}); switching to {next} for this turn"),
                            );
                            fallback = Some(next);
                            continue;
                        }
                    }
                    if let Some(wait) = self.api_retry_wait(&e, api_retries) {
                        api_retries += 1;
                        self.notice(
                            NoticeLevel::Warning,
                            format!(
                                "API Error: {e}. Retrying in {}s (attempt {api_retries}).",
                                wait.as_secs_f64().ceil() as u64
                            ),
                        );
                        // The SDK's `SDKAPIRetryMessage`: an IDE shows "Endpoint error 502.
                        // Retrying 3/10…" from `error_status` and `max_retries`.
                        let status = match &e {
                            ApiError::Http { status, .. } => json!(status),
                            _ => Value::Null,
                        };
                        self.system_event(
                            "api_retry",
                            json!({"attempt": api_retries, "max_retries": self.api_retry_cap(),
                                   "retry_delay_ms": wait.as_millis() as u64, "error_status": status,
                                   "error": e.to_string()}),
                        );
                        tokio::select! {
                            _ = cancel.cancelled() => {}
                            _ = tokio::time::sleep(wait) => {}
                        }
                        // The stream broke mid-reply: its reasoning goes back with the request sent
                        // again, so the retry goes on from it instead of starting over.
                        let broken = self.broken_reasoning.lock().unwrap().take();
                        if let (Some((reasoning, took)), true) = (broken, self.cfg.reminders) {
                            let secs = took.as_secs();
                            let what = format!(
                                "Your reply was cut off after {secs} seconds by an error ({e}), while you were still \
                                 reasoning; the request is sent again."
                            );
                            let h = self.reasoning_notes(&what, &model, &reasoning);
                            let mut event = h.event("broken_stream");
                            event["secs"] = json!(secs);
                            self.system_event("act_reminder", event);
                            self.push_user(Message::user_text(h.text), true, None, true);
                        }
                        continue;
                    }
                    let text = format!("API Error: {}", e.describe());
                    self.notice(NoticeLevel::Error, text.clone());
                    turn.errors.push(text.clone());
                    let mut r = self.finish(
                        started,
                        turn,
                        ResultSubtype::ErrorDuringExecution,
                        Some(text),
                        Some("api_error".into()),
                        None,
                    );
                    // Still too long after compacting: the next turn would fail the same way.
                    r.fatal = e.is_unrecoverable() || (e.is_prompt_too_long() && length_compactions > 0);
                    r.auth_failed = e.is_auth_failure();
                    return r;
                }
            };
            turn.api_calls += 1;
            // Each run of failures gets the full retry budget.
            api_retries = 0;
            self.record_usage(&model, &msg.usage.clone(), &mut turn);
            self.measure_context(&model, &msg);
            // A call the model wrote out as text is the call it meant (small and local models
            // do this): run it instead of ending the turn on a line of JSON.
            // Not where the answer itself is asked as JSON (`--json-schema`).
            if self.cfg.json_schema.is_none()
                && msg.stop_reason != Some(StopReason::MaxTokens)
                && msg.stop_reason != Some(StopReason::Refusal)
            {
                let promoted =
                    crate::textcall::promote(&mut msg.content, &|name| self.shared.tools.get(name).is_some());
                if !promoted.is_empty() {
                    msg.stop_reason = Some(StopReason::ToolUse);
                    self.system_event("tool_call_from_text", json!({"tools": promoted}));
                }
            }
            let text = msg.to_message().text();
            let next_step = announced_next_step(&text);
            // Read before `text` moves into `last_text`: a cut-off reply with no text was all reasoning.
            let reply_has_text = !text.is_empty();
            // The rest of an answer cut off by `max_tokens`: its text so far is in `last_text`.
            let was_continuation = continuing;
            if continuing {
                // A reply continued after `max_tokens` is one answer.
                last_text = Some(format!("{}{text}", last_text.take().unwrap_or_default()));
            } else if !text.is_empty() {
                last_text = Some(text);
            }
            let stop_reason = msg.stop_reason;
            self.settle_invalid_tool_inputs(&mut msg.content, stop_reason);
            let tool_uses: Vec<(String, String, Value)> =
                msg.to_message().tool_uses().map(|(a, b, c)| (a.to_string(), b.to_string(), c.clone())).collect();
            // A reply that was all reasoning: what an act reminder hands back where it isn't kept.
            let reasoning =
                if tool_uses.is_empty() && !reply_has_text { reasoning_of(&msg.content) } else { String::new() };
            // How much this reply thought, for the adaptive level (about four characters a token).
            self.last_thought = msg
                .content
                .iter()
                .map(|b| match b {
                    ContentBlock::Thinking { thinking, .. } => thinking.len() as u64 / 4,
                    _ => 0,
                })
                .sum();
            self.reasoning_seen |= self.last_thought > 0;
            if tool_uses.is_empty() && !reply_has_text {
                self.effort_step(crate::effort_loop::Step::AllThinking);
            } else {
                time_boxes = 0;
            }
            let wrote_todos =
                tool_uses.iter().any(|(_, name, _)| matches!(name.as_str(), "TodoWrite" | "TaskCreate" | "TaskUpdate"));
            self.push_assistant(msg);
            self.count_todo_reply(wrote_todos);
            self.publish_turn(started, &turn);

            // Budget (contract C7): checked after every call.
            if let Some(budget) = self.cfg.max_budget_usd {
                if self.state.total_cost_usd >= budget {
                    for (id, _, _) in &tool_uses {
                        self.push_user(
                            Message::user(vec![ContentBlock::tool_result(
                                id.clone(),
                                "Not run: the session's budget is used up.",
                                true,
                            )]),
                            true,
                            None,
                            false,
                        );
                    }
                    let text = format!("Reached maximum budget (${budget})");
                    self.notice(NoticeLevel::Error, text.clone());
                    turn.errors.push(text);
                    return self.finish(
                        started,
                        turn,
                        ResultSubtype::ErrorMaxBudgetUsd,
                        last_text,
                        Some("max_budget".into()),
                        None,
                    );
                }
            }

            // Unattended, a Finish call on its own is the reply that ends the run: answered, its
            // summary taken as the reply's text, and the reply goes through the end-of-turn checks
            // like any other. A note that sends the model back drops the claim.
            self.pending_finish = None;
            let mut tool_uses = tool_uses;
            let mut reply_has_text = reply_has_text;
            if self.cfg.autonomous
                && !self.cfg.is_subagent
                && tool_uses.len() == 1
                && tool_uses[0].1 == crate::finish::NAME
                && stop_reason != Some(StopReason::MaxTokens)
            {
                let (id, _, input) = tool_uses.remove(0);
                let claim = crate::finish::claim(&input);
                self.push_user(
                    Message::user(vec![ContentBlock::tool_result(id, crate::finish::RECEIVED, false)]),
                    false,
                    None,
                    true,
                );
                if let Some(summary) = claim["summary"].as_str().filter(|s| !s.trim().is_empty()) {
                    last_text = Some(summary.to_string());
                    reply_has_text = true;
                }
                self.pending_finish = Some(claim);
            }

            // Output cut off (GOALS pillar 2): a larger cap for the rest of the turn; a cut-off tool
            // call is answered with an error by exec; cut-off text is continued.
            continuing = false;
            if stop_reason == Some(StopReason::MaxTokens) {
                // Only output that needs the room gets a larger cap: text or a tool call cut off. A
                // reply that was all reasoning is asked to act on what it has (ACT_PROMPT), and twice
                // the room would let its next pass reason twice as long before it acts (path-tracing
                // on a 100,000-token reasoning model, 2026-11-10: three replies of 32,000 tokens of
                // reasoning each, minutes apiece, in a 30-minute run).
                let cut_output = reply_has_text || !tool_uses.is_empty();
                let base = self.base_output_cap(&model);
                if self.cfg.escalate_output && cut_output && self.output_cap.is_none() && base < ESCALATED_OUTPUT_TOKENS
                {
                    self.output_cap = Some(ESCALATED_OUTPUT_TOKENS);
                    self.system_event("output_limit", json!({"from": base, "to": ESCALATED_OUTPUT_TOKENS}));
                }
                if tool_uses.is_empty() && reply_has_text && continuations < MAX_CONTINUATIONS {
                    continuations += 1;
                    continuing = true;
                    self.push_user(Message::user_text(CONTINUE_PROMPT), true, None, true);
                    continue;
                }
                // All reasoning, nothing to continue: the next reply is a fresh step, not the rest of
                // this one, so `continuing` stays false. Counted per stretch without a tool call, not
                // per run: a long task can hit this many times, each time after real work.
                if self.cfg.reminders
                    && tool_uses.is_empty()
                    && !reply_has_text
                    && reasoning_cutoffs < MAX_REASONING_CUTOFFS
                {
                    reasoning_cutoffs += 1;
                    let h = self.act_reminder(ACT_PROMPT, ACT_CUTOFF, &model, &reasoning);
                    self.system_event("act_reminder", h.event("reasoning_cutoff"));
                    self.push_user(Message::user_text(h.text), true, None, true);
                    continue;
                }
            }

            if !tool_uses.is_empty() {
                // The model acted: a later reasoning-only cut-off starts a new stretch.
                reasoning_cutoffs = 0;
                // A call the model was already told would fail the same way is answered, not run.
                let refused: Vec<Option<crate::stuck::Refused>> = tool_uses
                    .iter()
                    .map(|(_, name, input)| {
                        let files_only = self.depends_on_files_only(name);
                        self.guard.would_repeat(name, input, files_only).filter(|_| self.cfg.reminders)
                    })
                    .collect();
                let to_run: Vec<(String, String, Value)> =
                    tool_uses.iter().zip(&refused).filter(|(_, r)| r.is_none()).map(|(c, _)| c.clone()).collect();
                // Calls that ran: a call answered without running is not work done (a goal's
                // "turns without using a tool" count them as none).
                turn.tool_calls += to_run.len() as u32;
                let writes_before = self.shared.history.writes_len();
                // Shell commands that may write: the files they name, as they are now.
                let shell_before: Vec<Option<crate::shell_edit::Before>> =
                    tool_uses.iter().map(|(_, name, input)| self.shell_edit_before(name, input)).collect();
                self.set_read_room(&model, &to_run);
                let mut ran = crate::exec::run_tools(&self.shared, &to_run, &cancel, self.mode_str()).await.into_iter();
                let writes_now = self.shared.history.writes_len();
                let mut results: Vec<crate::exec::CallResult> = tool_uses
                    .iter()
                    .zip(&refused)
                    .map(|((id, ..), r)| match r {
                        Some(r) => {
                            self.system_event("loop_guard", r.record());
                            let mut c = crate::exec::CallResult::plain(id, kodact_tools::ToolOutput::error(r.text()));
                            c.writes_after = writes_now;
                            c
                        }
                        None => ran.next().unwrap_or_else(|| {
                            crate::exec::CallResult::plain(
                                id,
                                kodact_tools::ToolOutput::error(kodact_tools::INTERRUPTED),
                            )
                        }),
                    })
                    .collect();
                if self.verifying() {
                    self.track_verification(&tool_uses, &results).await;
                }
                let stuck: Vec<crate::stuck::Stuck> = tool_uses
                    .iter()
                    .zip(&results)
                    .zip(&refused)
                    .filter(|((_, r), refused)| r.denial.is_none() && refused.is_none())
                    .map(|(pair, _)| pair)
                    .filter_map(|((_, name, input), r)| {
                        // Could the call have changed files? Then a command run after it may give a
                        // new result, and the guard doesn't call a repeat of it a loop.
                        let may_change = match name.as_str() {
                            "Edit" | "MultiEdit" | "Write" | "NotebookEdit" | "Task" | "Checkpoint" => {
                                !r.output.is_error
                            }
                            "Bash" => !self.shared.tools.get("Bash").map(|t| t.is_read_only(input)).unwrap_or(true),
                            _ => false,
                        };
                        self.guard.observe(name, input, &r.output.text_content(), r.output.is_error, may_change)
                    })
                    .collect();
                if self.cfg.edit_diagnostics || self.cfg.language_servers.is_some() || self.cfg.formatters.is_some() {
                    self.diagnose_edits(&tool_uses, &mut results, &model).await;
                }
                self.shell_edits_parse(&tool_uses, &mut results, &shell_before).await;
                self.watched.note_written(self.shared.history.writes_since(writes_before));
                let changed_named = self.watched.changed();
                let named_changed = !changed_named.is_empty();
                self.size_limits_told(&tool_uses, &mut results, &changed_named);
                if named_changed {
                    self.unsaved = None;
                }
                self.judge_limits(&tool_uses, &mut results, turn.api_calls, named_changed);
                let made_progress = self.made_progress(&tool_uses, &results, writes_before, &changed_named);
                // Long thinking: a quarter of the reply budget, at least 2,000 tokens.
                let long = self.last_thought >= u64::from(sent / 4).max(2_000);
                self.effort_step(if made_progress {
                    crate::effort_loop::Step::Progress
                } else if long {
                    crate::effort_loop::Step::LongNoProgress
                } else {
                    crate::effort_loop::Step::Other
                });
                for ((_, name, input), r) in tool_uses.iter().zip(&results) {
                    if name == "Bash" && r.denial.is_none() {
                        if let Some(c) = input.get("command").and_then(Value::as_str) {
                            self.ran_commands.push(c.to_string());
                            if self.cfg.nudges.unpinned_installs {
                                self.note_installs(c, &r.output.content.to_text());
                            }
                        }
                    }
                }
                let mut interrupted = cancel.is_cancelled();
                let time_up = self.time_up.load(std::sync::atomic::Ordering::SeqCst);
                for ((_, name, input), r) in tool_uses.iter().zip(results.iter_mut()) {
                    // A call the time limit cut says so: "Interrupted by user" would be false.
                    if time_up && r.output.is_error {
                        let text = r.output.text_content();
                        if text.contains(kodact_tools::INTERRUPTED) {
                            let structured = r.output.structured.take();
                            r.output = kodact_tools::ToolOutput::error(
                                text.replace(kodact_tools::INTERRUPTED, kodact_tools::TIME_LIMIT_STOP),
                            );
                            r.output.structured = structured;
                        }
                    }
                    if !r.output.is_error
                        && r.denial.is_none()
                        && self.shared.tools.get(name).is_none_or(|t| !t.is_read_only(input))
                    {
                        turn.changes_ran += 1;
                    }
                    // What an agent ran counts as run in this turn: its report may rest on it.
                    if matches!(name.as_str(), "Task" | "Agent") {
                        if let Some(ran) = r.output.structured.as_ref().and_then(|s| s["commandsRun"].as_array()) {
                            self.ran_commands.extend(ran.iter().filter_map(Value::as_str).map(str::to_string));
                        }
                    }
                    if matches!(name.as_str(), "Task" | "Agent") && !r.output.is_error {
                        let what = input.get("description").and_then(Value::as_str).unwrap_or("agent").to_string();
                        turn.reports.push((what, r.output.text_content()));
                    }
                }
                for r in results {
                    if let Some(d) = r.denial {
                        turn.denials.push(d);
                    }
                    if r.interrupt_turn {
                        interrupted = true;
                    }
                    if let Some(s) = r.stop {
                        turn.stop = Some(s);
                    }
                    // EnterWorktree / ExitWorktree: the session moves once this step's results are in.
                    if let Some(to) = r.output.structured.as_ref().and_then(|s| s["moveTo"].as_str()) {
                        if !r.output.is_error && !self.cfg.is_subagent {
                            self.pending_move = Some(std::path::PathBuf::from(to));
                        }
                    }
                    if let Some(sub) = r.output.structured.as_ref().and_then(|s| s.get("subagentUsage")) {
                        self.record_subagent_usage(sub);
                    }
                    // A request a tool made itself (the Advisor): priced here, custom pricing included.
                    if let Some(side) = r.output.structured.as_ref().and_then(|s| s.get("sideUsage")) {
                        let model = side["model"].as_str().unwrap_or_default().to_string();
                        if let Ok(u) = serde_json::from_value::<Usage>(side["usage"].clone()) {
                            self.record_side_usage(&model, &u);
                        }
                    }
                    let block = ContentBlock::ToolResult {
                        tool_use_id: r.id.clone(),
                        content: r.output.content.clone(),
                        is_error: if r.output.is_error { Some(true) } else { None },
                        cache_control: None,
                    };
                    self.push_user(Message::user(vec![block]), false, r.output.structured.clone(), true);
                }
                // Background commands that exited meanwhile, told with the results.
                if let Some(text) = self.background_exits().await {
                    self.push_user(Message::user_text(text), true, None, true);
                }
                self.publish_turn(started, &turn);
                if let (Some(s), false, true) = (stuck.first(), interrupted, self.cfg.reminders) {
                    self.system_event("loop_guard", s.record());
                    self.push_user(Message::user_text(s.text()), true, None, true);
                }
                if !interrupted {
                    if let Some(text) = self.stale_note(turn.api_calls, false) {
                        self.push_user(Message::user_text(text), true, None, true);
                    }
                }
                if self.cfg.reminders && !final_warned && !interrupted {
                    if let Some(text) = self.final_time_warning() {
                        // The last stage says all the first stage's time warning would, more firmly.
                        final_warned = true;
                        self.system_event("time_warning", json!({"stage": "final"}));
                        self.push_user(Message::user_text(text), true, None, true);
                    }
                }
                if self.cfg.reminders && !budget_warned && !interrupted {
                    if let Some(text) = self.budget_warning(turn.api_calls, final_warned) {
                        budget_warned = true;
                        self.push_user(Message::user_text(text), true, None, true);
                    }
                }
                if !interrupted && !budget_warned {
                    if let Some(text) = self.clock_note(started, &turn) {
                        self.push_user(Message::user_text(text), true, None, true);
                    }
                }
                if !interrupted {
                    if let Some(body) = self.todo_reminder_due() {
                        let text = format!("<system-reminder>\n{body}\n</system-reminder>");
                        self.push_user(Message::user_text(text), true, None, true);
                    }
                }
                if interrupted {
                    cancel.cancel();
                    self.push_user(Message::user_text(self.stop_marker(true)), true, None, true);
                    return self.finish(
                        started,
                        turn,
                        ResultSubtype::Success,
                        last_text,
                        Some("interrupted".into()),
                        None,
                    );
                }
                // What you sent while it worked: the model reads it now, at its next step.
                if !self.cfg.is_subagent {
                    self.deliver_steers();
                }
                if self.pending_move.is_some() && turn.stop.is_none() {
                    return self.finish(started, turn, ResultSubtype::Success, last_text, Some("moved".into()), None);
                }
                if let Some(reason) = turn.stop.clone() {
                    self.notice(NoticeLevel::Info, format!("Stopped by hook: {reason}"));
                    return self.finish(
                        started,
                        turn,
                        ResultSubtype::Success,
                        last_text,
                        Some("hook_stopped".into()),
                        None,
                    );
                }
                continue;
            }
            if stop_reason == Some(StopReason::PauseTurn) {
                continue;
            }

            // Commands that outlived their Bash timeout went on in the background: the turn doesn't
            // end while they run, so their result isn't lost (unattended, the run's end would stop
            // them). It waits for them, then goes on with how they ended.
            if background_waits < BACKGROUND_WAITS && stop_reason != Some(StopReason::Refusal) {
                let ended = self.wait_for_background(&cancel).await;
                if let Some(text) = ended {
                    background_waits += 1;
                    self.push_user(Message::user_text(text), true, None, true);
                    continue;
                }
            }

            // The notes due as the turn would end go in one message: one model call, not one
            // each (docs/goal.md, rule 8). Each is still counted, and logged, on its own.
            let refused = stop_reason == Some(StopReason::Refusal);
            let mut notes: Vec<String> = vec![];

            // Unattended runs (GOALS pillar 5): no finishing without an attempt.
            if self.cfg.reminders
                && self.cfg.autonomous
                && !self.cfg.is_subagent
                && !attempt_reminded
                && turn.tool_calls == 0
                && !refused
            {
                attempt_reminded = true;
                self.system_event("attempt_reminder", json!({}));
                notes.push(ATTEMPT_REMINDER.to_string());
            }

            // Unattended runs: a reply that announces its next step ("Let me check...") and makes
            // no tool call would end the run with that step undone. Else, open todos.
            if self.cfg.reminders && self.cfg.autonomous && !self.cfg.is_subagent && !refused {
                if let (Some(line), true) = (next_step.as_deref(), next_step_reminders < FINISH_REMINDERS) {
                    next_step_reminders += 1;
                    self.system_event("next_step_reminder", json!({"line": line}));
                    notes.push(next_step_reminder(line));
                } else {
                    let open = self.unfinished_todos();
                    if !open.is_empty() && todo_reminders < FINISH_REMINDERS {
                        todo_reminders += 1;
                        self.system_event("todo_reminder", json!({"open": open}));
                        notes.push(self.plan_words(&todo_reminder(&open)));
                    }
                }
            }

            // A one-shot run that isn't unattended: sent back once on open todos. Unattended
            // runs have their own, firmer reminders above.
            if self.cfg.one_shot
                && !self.cfg.autonomous
                && !self.cfg.is_subagent
                && self.cfg.reminders
                && todo_reminders == 0
                && !refused
            {
                let open = self.unfinished_todos();
                if !open.is_empty() {
                    todo_reminders += 1;
                    self.system_event("todo_reminder", json!({"open": open, "one_shot": true}));
                    notes.push(self.plan_words(&one_shot_todo_reminder(&open)));
                }
            }

            // What the request names and isn't there (`nudges.constraints`): said once a turn.
            if self.cfg.reminders
                && self.cfg.nudges.constraints
                && !self.cfg.is_subagent
                && !self.constraints_told
                && !refused
            {
                self.constraints_told = true;
                let missing = self.watched.still_missing();
                let places = self.watched.looked_for_each(&missing);
                let report = crate::named::report_at(
                    &self.named,
                    missing,
                    &places,
                    &self.shared.tool_ctx.project_dir,
                    &self.ran_commands,
                );
                if let Some((text, record)) = report {
                    self.system_event("nudge", record);
                    notes.push(text);
                }
            }

            // Packages installed with no version, once each, when the turn wrote files
            // (`nudges.unpinnedInstalls`): the checks covered the version installed, no other.
            if self.cfg.reminders
                && self.cfg.nudges.unpinned_installs
                && !self.cfg.is_subagent
                && !refused
                && self.shared.history.writes_len() > 0
            {
                let untold: Vec<crate::installs::Unpinned> =
                    self.unpinned.iter().filter(|(_, told)| !told).map(|(u, _)| u.clone()).collect();
                if !untold.is_empty() {
                    for (_, told) in self.unpinned.iter_mut() {
                        *told = true;
                    }
                    let (text, record) = crate::installs::note(&untold);
                    self.system_event("nudge", record);
                    notes.push(text);
                }
            }

            // A result that met every limit was printed and never written: said once at the end.
            if !refused {
                if let Some(text) = self.stale_note(turn.api_calls, true) {
                    notes.push(text);
                }
            }

            // A version that passed is saved and the files now fail: said once a turn. Restoring
            // it is the model's choice (or the person's), never KodAct's.
            if self.cfg.reminders && !self.passing_told && !refused {
                if let Some(note) = self.passing_note() {
                    self.passing_told = true;
                    let (label, ..) = self.passing.clone().unwrap_or_default();
                    self.system_event(
                        "nudge",
                        json!({"kind": crate::nudges::Nudge::PassingSnapshot.as_str(), "label": label}),
                    );
                    notes.push(format!(
                        "<system-reminder>\n{note} If you can't fix the failure, put that version back rather than \
                         finish on a failing one, or say why the failing one is right.\n</system-reminder>"
                    ));
                }
            }

            // Verification loop (GOALS pillar 3): no finishing on unchecked changes. After the
            // passing-version note, which already says the files fail.
            if self.cfg.reminders && !refused {
                if let Some(text) = self.verification_reminder().await {
                    notes.push(text);
                }
            }

            // An answer that says a command ran, or reports what it showed, when no such command
            // ran in the turn (GOALS pillar 3; field test M3): told once, whatever else is due.
            if self.cfg.reminders && !refused && !self.claims_told {
                let claimed = crate::claims::claimed_commands(last_text.as_deref().unwrap_or(""));
                let unrun = crate::claims::unrun(&claimed, &self.ran_commands);
                if !unrun.is_empty() {
                    self.claims_told = true;
                    self.system_event("unrun_claim", json!({"commands": unrun}));
                    notes.push(crate::claims::note(&unrun));
                }
            }

            // A Finish whose claim lists requirements it doesn't show met: answered with them.
            if let Some(text) = self.unmet_note(refused) {
                notes.push(text);
            }

            // A Finish that claims the work verified, with nothing else to say: a separate check
            // reads the conversation as evidence (the 13 deep-thinking false successes of
            // 2026-11-16 all claimed verified; the model grades its own work kindly).
            if notes.is_empty() && !refused {
                if let Some(text) = self.finish_check_note(&model, &cancel, &mut turn).await {
                    notes.push(text);
                }
            }

            if !notes.is_empty() {
                self.push_user(Message::user_text(notes.join("\n\n")), true, None, true);
                continue;
            }

            // A reply that ended with no text and no tool call answers nothing, whatever ended it: ask
            // for the next step or the answer instead of ending the turn. Same budget as the
            // reasoning cut-offs: three in a row with no tool call between them end the turn.
            if self.cfg.reminders
                && !reply_has_text
                && !was_continuation
                && stop_reason != Some(StopReason::Refusal)
                && reasoning_cutoffs < MAX_REASONING_CUTOFFS
            {
                reasoning_cutoffs += 1;
                let h = self.act_reminder(EMPTY_REPLY_PROMPT, EMPTY_REPLY, &model, &reasoning);
                self.system_event("act_reminder", h.event("empty_reply"));
                self.push_user(Message::user_text(h.text), true, None, true);
                continue;
            }

            // Unattended: what still runs in the background is stopped when the session ends,
            // right after this turn, so a service the task needs would be gone before anything
            // checks it (9ef0955). Said once, with what is still running.
            if self.cfg.reminders
                && self.cfg.autonomous
                && !self.cfg.is_subagent
                && !background_reminded
                && stop_reason != Some(StopReason::Refusal)
            {
                if let Some(text) = self.background_reminder() {
                    background_reminded = true;
                    self.push_user(Message::user_text(text), true, None, true);
                    continue;
                }
            }

            // Unattended, a reply that did work and ends in plain text skips the claim a script
            // reads: asked once for Finish, after every other check (9 of 16 quick-thinking false
            // successes, 2026-11-17, ended this way).
            if reply_has_text && stop_reason != Some(StopReason::Refusal) {
                if let Some(text) = self.finish_missing_note(refused, turn.tool_calls) {
                    self.push_user(Message::user_text(text), true, None, true);
                    continue;
                }
            }

            // `--json-schema`: a final reply that isn't JSON, or doesn't fit the schema, goes back to
            // the model with what's wrong (some endpoints ignore the schema the request carries).
            if let (Some(schema), false) = (self.cfg.json_schema.clone(), refused) {
                let text = last_text.clone().unwrap_or_default();
                let issues = match crate::schema_check::reply_json(&text) {
                    None => vec!["the reply is not JSON".to_string()],
                    Some(v) => crate::schema_check::problems(&schema, &v),
                };
                if !issues.is_empty() {
                    if schema_retries >= MAX_SCHEMA_RETRIES {
                        let msg = format!(
                            "The final reply still doesn't match --json-schema after {MAX_SCHEMA_RETRIES} retries: {}",
                            issues.join("; ")
                        );
                        self.notice(NoticeLevel::Error, msg.clone());
                        turn.errors.push(msg);
                        return self.finish(
                            started,
                            turn,
                            ResultSubtype::ErrorMaxStructuredOutputRetries,
                            last_text,
                            Some("end_turn".into()),
                            None,
                        );
                    }
                    schema_retries += 1;
                    self.system_event("schema_retry", json!({"attempt": schema_retries, "problems": issues}));
                    self.push_user(
                        Message::user_text(format!(
                            "<system-reminder>\nYour final answer must be only a JSON value that matches the \
                             requested schema, with no other text. What's wrong with the last one:\n- {}\nReply \
                             again with the corrected JSON only.\n</system-reminder>",
                            issues.join("\n- ")
                        )),
                        true,
                        None,
                        true,
                    );
                    continue;
                }
            }

            // Stop / SubagentStop hook (contract C11: exit 2 makes the model keep going).
            let stop_event = if self.cfg.is_subagent { HookEvent::SubagentStop } else { HookEvent::Stop };
            // `last_assistant_message`: the reply the turn would end on, so a hook can check what it
            // claims without reading the transcript.
            let fields = json!({"stop_hook_active": stop_hook_active, "last_assistant_message": last_text.clone().unwrap_or_default()});
            let o = self.shared.hooks.run(stop_event, None, self.mode_str(), fields, &cancel).await;
            for m in &o.user_messages {
                self.notice(NoticeLevel::Warning, m.clone());
            }
            if let (Some(feedback), None) = (o.blocked.clone(), o.stop.clone()) {
                if stop_event.exit2_effect() == Exit2Effect::BlockToModel {
                    stop_hook_active = true;
                    self.push_user(Message::user_text(format!("Stop hook feedback:\n{feedback}")), true, None, true);
                    continue;
                }
            }
            // `additionalContext` from a Stop hook keeps the turn going with it, as the reference CLI
            // does: the hook has something the model must answer before it finishes. The hook sees
            // `stop_hook_active` on the next stop, which is how it avoids asking forever.
            if o.stop.is_none() && !o.additional_context.is_empty() {
                stop_hook_active = true;
                let context = o.additional_context.join("\n");
                self.push_user(Message::user_text(format!("Stop hook feedback:\n{context}")), true, None, true);
                continue;
            }
            // `continue: false` from a Stop hook: the run stops here, nothing follows it.
            if let Some(reason) = o.stop.clone() {
                self.notice(NoticeLevel::Info, format!("Stopped by hook: {reason}"));
                turn.stop = Some(reason);
                return self.finish(
                    started,
                    turn,
                    ResultSubtype::Success,
                    last_text,
                    Some("hook_stopped".into()),
                    None,
                );
            }
            let reason = match stop_reason {
                Some(StopReason::EndTurn) | None => "end_turn",
                Some(StopReason::MaxTokens) => "max_tokens",
                Some(StopReason::StopSequence) => "stop_sequence",
                Some(StopReason::Refusal) => "refusal",
                Some(StopReason::ModelContextWindowExceeded) => "model_context_window_exceeded",
                Some(StopReason::ToolUse) => "tool_use",
                Some(StopReason::PauseTurn) => "pause_turn",
                Some(StopReason::Other) => "other",
            };
            // Ended with no answer: the last replies were all reasoning, and the reminders to act
            // are used up. "Success" would tell a script the work was done (9ef0955: four replies cut
            // off while reasoning, nothing written, reported as success).
            if !reply_has_text && !was_continuation && stop_reason != Some(StopReason::Refusal) {
                self.notice(NoticeLevel::Error, NO_ANSWER);
                turn.errors.push(NO_ANSWER.into());
                return self.finish(
                    started,
                    turn,
                    ResultSubtype::ErrorDuringExecution,
                    None,
                    Some(reason.into()),
                    None,
                );
            }
            return self.finish(started, turn, ResultSubtype::Success, last_text, Some(reason.into()), None);
        }
    }

    /// Tool calls whose arguments weren't valid JSON (GOALS pillar 4). A call cut off by
    /// `max_tokens` stays marked as cut off. One the model ended itself was written invalid:
    /// it is repaired when a small, safe fix makes it an object (a missing comma, quote or
    /// brace, raw newlines in a string), and otherwise marked invalid, so the model is told
    /// what was wrong instead of being told to write less.
    fn settle_invalid_tool_inputs(&self, content: &mut [ContentBlock], stop_reason: Option<StopReason>) {
        if stop_reason == Some(StopReason::MaxTokens) {
            return;
        }
        for block in content.iter_mut() {
            let ContentBlock::ToolUse { name, input, .. } = block else { continue };
            let Some(problem) = input.get(kodact_api::TRUNCATED_INPUT).and_then(Value::as_str).map(str::to_string)
            else {
                continue;
            };
            let raw = input.get(kodact_api::RAW_INPUT).and_then(Value::as_str).unwrap_or_default().to_string();
            if let Some(fixed) = kodact_api::repair_json(&raw) {
                self.system_event("tool_input_repaired", json!({"tool": name, "problem": problem}));
                *input = Value::Object(fixed);
            } else {
                let problem = problem.replacen("incomplete JSON", "invalid JSON", 1);
                *input = json!({ kodact_api::INVALID_INPUT: problem, kodact_api::RAW_INPUT: raw });
            }
        }
    }

    /// One reply of the model, counted for the task-list reminder (`nudges.todoTracking`), as the
    /// reference CLI counts them: every reply, with tools or without. One that calls TodoWrite
    /// starts the count again.
    fn count_todo_reply(&mut self, wrote: bool) {
        let (since_write, since_note) = &mut self.todo_steps;
        *since_write = if wrote { 0 } else { since_write.saturating_add(1) };
        *since_note = since_note.saturating_add(1);
    }

    /// Whether the task-list notes apply (`nudges.todoTracking`): KodAct's reminders on, the main
    /// agent, and TodoWrite offered.
    fn todo_tracking_on(&self) -> bool {
        self.cfg.nudges.todo_tracking
            && self.cfg.reminders
            && !self.cfg.is_subagent
            && self.offered_tools().iter().any(|t| t.name == "TodoWrite" || t.name == "TaskCreate")
    }

    /// The task list as it stands, one `- [status] task` line each.
    fn todo_lines(&self) -> Vec<String> {
        self.shared
            .tool_ctx
            .todos
            .lock()
            .unwrap()
            .iter()
            .filter_map(|t| {
                let status = t.get("status").and_then(Value::as_str).unwrap_or("pending");
                let content = t.get("content").and_then(Value::as_str).unwrap_or("");
                (!content.is_empty()).then(|| format!("- [{status}] {content}"))
            })
            .collect()
    }

    /// The task-list reminder, when it is due (`nudges.todoTracking`): no TodoWrite call in the
    /// last [`crate::nudges::TODO_STEPS`] replies, and no reminder in as many, the reference CLI's
    /// cadence. It shows the list as it stands, so the model can bring it up to date at once. The
    /// note's text, for the caller to send with the step's results or with the next prompt.
    fn todo_reminder_due(&mut self) -> Option<String> {
        let replies = crate::nudges::TODO_STEPS;
        if !self.todo_tracking_on() || self.todo_steps.0 < replies || self.todo_steps.1 < replies {
            return None;
        }
        self.todo_steps.1 = 0;
        let since = self.todo_steps.0;
        self.system_event("nudge", json!({"kind": crate::nudges::Nudge::TodoTracking.as_str(), "replies": since}));
        Some(self.plan_words(&todo_reminder_body(since, &self.todo_lines())))
    }

    /// The task-list note that goes with a prompt (`nudges.todoTracking`): as a conversation
    /// starts (no reply yet) with the list empty, the reference CLI's note that it is empty; else
    /// the reminder, when it is due.
    fn todo_note_for_prompt(&mut self) -> Option<String> {
        if !self.todo_tracking_on() {
            return None;
        }
        let started = self.state.messages.iter().any(|m| m.role == kodact_types::Role::Assistant);
        if !started && self.todo_lines().is_empty() {
            self.system_event("nudge", json!({"kind": crate::nudges::Nudge::TodoTracking.as_str(), "empty": true}));
            return Some(self.plan_words(TODO_EMPTY_NOTE));
        }
        self.todo_reminder_due()
    }

    /// The last stage of the time warning: a twelfth of `--max-time` left, and at least 90
    /// seconds. Past the first warning's "wrap up", a run still mid-change when the clock stops it
    /// keeps whatever is on disk then: 24 of the 41 failures of the quick-thinking Harbor run of
    /// 2026-11-17 were timeouts. Said once a turn.
    fn final_time_warning(&self) -> Option<String> {
        let t = self.cfg.time_limit.as_ref()?;
        let left = t.remaining();
        if left > (t.total / 12).max(FINAL_WARNING_FLOOR) || left.is_zero() {
            return None;
        }
        let end = if self.cfg.autonomous && self.shared.tools.get(crate::finish::NAME).is_some() {
            "call Finish, marking what isn't met"
        } else {
            "end with what is done, what was verified and what remains"
        };
        Some(format!(
            "<system-reminder>\nAbout {} of the run's time left (--max-time): the run stops at the limit, wherever \
             you are. Start nothing new. Make sure every file the request asks for is on disk now, in the best \
             working version you have (put back a better one you tested, if the current one is worse or broken), \
             run one quick check of it, then {end}.\n</system-reminder>",
            about(left)
        ))
    }

    /// A heads-up when this run's turn, spending or time limit is close (GOALS pillar 5), so the model
    /// wraps up with a report instead of being cut off mid-change.
    /// Past the last stage of the time warning (`time_told`), only the turn and spending limits.
    fn budget_warning(&self, calls: u32, time_told: bool) -> Option<String> {
        let turns_left = self.cfg.max_turns.filter(|m| *m >= 6).map(|m| m.saturating_sub(calls)).filter(|l| *l <= 3);
        let money_left = self
            .cfg
            .max_budget_usd
            .map(|b| b - self.state.total_cost_usd)
            .filter(|left| self.cfg.max_budget_usd.map(|b| *left <= b * 0.15).unwrap_or(false));
        // A fifth of the time left, and at least a minute.
        let time_left = self
            .cfg
            .time_limit
            .map(|t| (t.remaining(), t.total))
            .filter(|(left, total)| !time_told && *left <= (*total / 5).max(Duration::from_secs(60)))
            .map(|(left, _)| left);
        let what = match (turns_left, money_left, time_left) {
            (Some(t), _, _) => {
                format!("{t} model call{} left in this run (--max-turns)", if t == 1 { "" } else { "s" })
            }
            (None, Some(m), _) => format!("${m:.2} of the run's budget left (--max-budget-usd)"),
            (None, None, Some(left)) => format!("{} of the run's time left (--max-time)", about(left)),
            (None, None, None) => return None,
        };
        Some(format!(
            "<system-reminder>\nYou have {what}. Wrap up: if the version now in place tested worse than one \
             you had before, put the better one back first. Then finish the most important change, check it, and \
             end with what is done, what was verified and what remains.\n</system-reminder>"
        ))
    }

    /// `carryReasoning` is on for `model`: its endpoint drops reasoning between requests (chat
    /// completions, but for Gemini's models), and hasn't refused it sent back.
    fn carries_reasoning(&self, model: &str) -> bool {
        self.cfg.carry_reasoning
            && !self.shared.provider.resends_reasoning(model)
            && !self.carry_refused.contains(model)
    }

    /// The next request sends `model` its reasoning back: the provider's own way, or carried.
    fn keeps_reasoning(&self, model: &str) -> bool {
        self.shared.provider.resends_reasoning(model) || self.carries_reasoning(model)
    }

    /// `carryReasoning`: mark `req` for the writer to send back the reasoning of every reply still
    /// in the conversation (`reasoning_content`), as DeepSeek's thinking mode asks when tools are
    /// used ("the `reasoning_content` of all previous turns should be passed back to the API"). A
    /// reply that worked something out keeps it for the next step instead of working it out
    /// again. The window bounds it as it bounds everything else: compaction counts it
    /// ([`Self::keeps_reasoning`]) and summarizes it away with the rest.
    fn carry_reasoning_into(&self, req: &mut MessagesRequest, model: &str) {
        let carried = self.carries_reasoning(model)
            && req.messages.iter().any(|m| {
                m.role == kodact_types::Role::Assistant
                    && m.content
                        .iter()
                        .any(|b| matches!(b, ContentBlock::Thinking { thinking, .. } if !thinking.is_empty()))
            });
        req.carry_reasoning = carried;
        self.last_carried.store(carried, std::sync::atomic::Ordering::Relaxed);
    }

    /// The clock (`nudges.clock`): the facts of where the work stands, no advice (what to do with
    /// them is the model's call).
    /// - With a time limit: once each time another tenth of it has gone, until the last fifth
    ///   (the wrap-up warning's): time used and left, tokens written, replies and their length.
    /// - Without one (everyday use): every [`CLOCK_REPLIES`] replies of a request, how long the
    ///   request has run, its replies and their length, the tokens it wrote. A short request
    ///   never hears it.
    ///
    /// Either way, then the files the request asks for that don't exist yet or are over the size
    /// it allows.
    fn clock_note(&mut self, turn_started: Instant, turn: &TurnAcc) -> Option<String> {
        if !self.cfg.reminders || self.cfg.is_subagent || !self.cfg.nudges.clock {
            return None;
        }
        let Some(t) = self.cfg.time_limit.as_ref() else {
            return self.request_clock_note(turn_started, turn);
        };
        let (used, left) = (t.started.elapsed(), t.remaining());
        if left <= (t.total / 5).max(Duration::from_secs(60)) {
            return None;
        }
        let tenth = (used.as_secs_f64() / t.total.as_secs_f64().max(1e-9) * 10.0) as u32;
        if tenth == 0 || tenth <= self.clock_told {
            return None;
        }
        self.clock_told = tenth;
        let written = self.state.total_usage.output_tokens;
        let lost = self.lost_reply_secs;
        let mut lines = vec![format!(
            "Time: {} of {} used, {} left. Written so far: {} tokens.",
            clock_time(used),
            clock_time(t.total),
            // From the same whole seconds as "used", so the two add up to the limit.
            clock_time(Duration::from_secs(t.total.as_secs().saturating_sub(used.as_secs()))),
            thousands(written)
        )];
        // The model's own pace, measured: how many replies so far, and how long one takes.
        if let Some(pace) = pace_line(&self.reply_secs, "Replies so far") {
            lines.push(pace);
        }
        if let Some(l) = lost_line(lost) {
            lines.push(l);
        }
        let (missing, over) = self.clock_deliverables(&mut lines);
        self.system_event(
            "nudge",
            json!({
                "kind": crate::nudges::Nudge::Clock.as_str(),
                "used_s": used.as_secs(),
                "left_s": left.as_secs(),
                "output_tokens": written,
                "missing_files": missing,
                "over_limit": over,
            }),
        );
        Some(format!("<system-reminder>\n{}\n</system-reminder>", lines.join("\n")))
    }

    /// The clock without a time limit: every [`CLOCK_REPLIES`] replies of the request.
    fn request_clock_note(&mut self, started: Instant, turn: &TurnAcc) -> Option<String> {
        let replies = turn.api_calls;
        if replies == 0 || replies / CLOCK_REPLIES <= self.clock_turn_told {
            return None;
        }
        self.clock_turn_told = replies / CLOCK_REPLIES;
        let ran = started.elapsed();
        let (at, lost_at) = self.clock_turn_marks;
        let mut lines = vec![format!(
            "Time: this request has run {}. Written so far: {} tokens.",
            clock_time(ran),
            thousands(turn.usage.output_tokens)
        )];
        if let Some(pace) = pace_line(self.reply_secs.get(at..).unwrap_or_default(), "Replies in this request") {
            lines.push(pace);
        }
        if let Some(l) = lost_line(self.lost_reply_secs - lost_at) {
            lines.push(l);
        }
        let (missing, over) = self.clock_deliverables(&mut lines);
        self.system_event(
            "nudge",
            json!({
                "kind": crate::nudges::Nudge::Clock.as_str(),
                "request_s": ran.as_secs(),
                "replies": replies,
                "output_tokens": turn.usage.output_tokens,
                "missing_files": missing,
                "over_limit": over,
            }),
        );
        Some(format!("<system-reminder>\n{}\n</system-reminder>", lines.join("\n")))
    }

    /// The clock's lines about the request's files: those it asks for that don't exist yet, and
    /// those over the size it allows. Returns both lists, for the record.
    fn clock_deliverables(&self, lines: &mut Vec<String>) -> (Vec<String>, Vec<crate::named::OverLimit>) {
        let missing = self.watched.still_missing();
        if !missing.is_empty() {
            let names: Vec<String> = missing.iter().map(|f| format!("`{f}`")).collect();
            lines.push(format!("Files the request asks for that don't exist yet: {}.", names.join(", ")));
        }
        let over = self.named.over_limits(&self.shared.tool_ctx.project_dir);
        for o in &over {
            lines.push(format!(
                "`{}` is {} bytes; the request allows {} at most.",
                o.file,
                thousands(o.size),
                thousands(o.limit)
            ));
        }
        (missing, over)
    }

    /// Background commands that exited since the model last heard of them: a note for it, and
    /// any check among them recorded for the verification loop.
    async fn background_exits(&mut self) -> Option<String> {
        let exited = self.shared.tool_ctx.shells.take_exited();
        if exited.is_empty() {
            return None;
        }
        let shells: Vec<Value> = exited
            .iter()
            .map(|sh| {
                let code = match sh.status() {
                    kodact_tools::shells::ShellStatus::Completed(code) => code,
                    _ => None,
                };
                json!({"id": sh.id(), "command": sh.command, "exit_code": code, "seconds": sh.runtime().as_secs()})
            })
            .collect();
        self.system_event("background_exit", json!({"shells": shells}));
        let mut refresh = false;
        for sh in &exited {
            if let Some(i) = self.verify.pending.iter().position(|(id, ..)| id == sh.id()) {
                let (_, command, writes_after) = self.verify.pending.remove(i);
                let passed = sh.status() == kodact_tools::shells::ShellStatus::Completed(Some(0));
                self.verify.write_mark = writes_after;
                let changed = self.shared.history.writes_since(0);
                self.verify.last_hidden = passed && self.hides_result(&command, &self.check_commands(), &changed);
                self.verify.last_check = Some((command, !passed));
                refresh = true;
            }
        }
        if refresh {
            self.refresh_verify_baseline().await;
        }
        kodact_tools::builtin::exit_notice_with(&exited, &self.shared.tool_ctx.shells)
    }

    /// Before the turn ends: wait for commands that outlived their Bash timeout and still run,
    /// up to [`BACKGROUND_WAIT`] (and a minute short of the run's time limit), then say how they
    /// ended. `None` when nothing runs, no time is left, or the wait was interrupted.
    async fn wait_for_background(&mut self, cancel: &CancellationToken) -> Option<String> {
        let shells = self.shared.tool_ctx.shells.clone();
        let running = shells.awaited_running();
        if running.is_empty() {
            return None;
        }
        let mut limit = BACKGROUND_WAIT;
        if let Some(t) = self.cfg.time_limit {
            limit = limit.min(t.remaining().saturating_sub(Duration::from_secs(60)));
        }
        if limit < Duration::from_secs(5) {
            return None;
        }
        let ids: Vec<&str> = running.iter().map(|sh| sh.id()).collect();
        self.notice(NoticeLevel::Info, format!("Waiting for {} to finish (up to {})", ids.join(", "), about(limit)));
        self.system_event("background_wait", json!({"shells": ids, "limit_ms": limit.as_millis() as u64}));
        let started = std::time::Instant::now();
        let all = async {
            for sh in &running {
                sh.wait().await;
            }
        };
        tokio::select! {
            _ = all => {}
            _ = tokio::time::sleep(limit) => {}
            _ = cancel.cancelled() => return None,
        }
        let still: Vec<_> =
            running.iter().filter(|sh| sh.status() == kodact_tools::shells::ShellStatus::Running).cloned().collect();
        let notes: Vec<String> =
            [self.background_exits().await, kodact_tools::builtin::still_running_notice(&still, started.elapsed())]
                .into_iter()
                .flatten()
                .collect();
        (!notes.is_empty()).then(|| notes.join("\n"))
    }

    /// Commands started in the background that still run as an unattended turn ends, as a
    /// reminder that they will be stopped (`None` when there are none). Commands a Bash call moved
    /// to the background at its timeout aren't listed: the turn waits for those.
    fn background_reminder(&self) -> Option<String> {
        let running: Vec<_> = self
            .shared
            .tool_ctx
            .shells
            .list()
            .into_iter()
            .filter(|sh| sh.status() == kodact_tools::shells::ShellStatus::Running && !sh.is_awaited())
            .collect();
        if running.is_empty() {
            return None;
        }
        let ids: Vec<&str> = running.iter().map(|sh| sh.id()).collect();
        self.system_event("background_reminder", json!({"shells": ids}));
        let list = running
            .iter()
            .take(5)
            .map(|sh| {
                let c = sh.command.trim();
                let c = if c.chars().count() > 200 {
                    format!("{}…", c.chars().take(200).collect::<String>())
                } else {
                    c.to_string()
                };
                format!("`{c}` ({})", sh.id())
            })
            .collect::<Vec<_>>()
            .join(", ");
        let ports_isolated = self.shared.tool_ctx.sandbox_now().is_some_and(|(b, p)| p.isolates_ports(b));
        Some(background_text(&list, ports_isolated))
    }

    /// The reminder after a reply that was all reasoning, with what it hands back of that
    /// reasoning. Where the next request sends reasoning back (the provider's own way, or
    /// `carryReasoning`) the reply keeps it, and `plain` applies. Elsewhere (chat completions) it
    /// is dropped, and "do not restart the analysis" asks for what the model no longer has: a run
    /// (9ef0955) began the same analysis again in three cut-off replies in a row and wrote
    /// nothing. There, the reminder carries the reasoning.
    fn act_reminder(&self, plain: &str, what: &str, model: &str, reasoning: &str) -> Handback {
        if reasoning.trim().is_empty() || self.keeps_reasoning(model) {
            return Handback::plain(plain);
        }
        self.reasoning_notes(what, model, reasoning)
    }

    /// `what` happened, with the reasoning handed back as far as the model's limits allow
    /// ([`handback::budget_bytes`]): the reply cap, and the room before the next request compacts
    /// (the threshold already keeps the reply's room). What doesn't fit is saved whole in the
    /// spill directory, under a name no other writer can take.
    fn reasoning_notes(&self, what: &str, model: &str, reasoning: &str) -> Handback {
        let info = kodact_api::models::model_info_or_default(model);
        let cap = u64::from(self.output_cap.unwrap_or_else(|| self.base_output_cap(model)).min(info.max_output));
        let room = self.autocompact_at(model).saturating_sub(self.projected_context_tokens());
        let above = handback::handed_back(&self.state.messages);
        handback::notes(what, reasoning, &above, handback::budget_bytes(cap, room), |whole| {
            kodact_tools::spill_numbered(self.shared.tool_ctx.spill_dir.as_deref(), "reasoning", whole)
        })
    }

    /// Is this tool's result decided by the call and the files alone? Then a call that failed
    /// the same way three times, with no file changed since, fails again. A name no tool has is
    /// one of them: sending it again never finds a tool.
    fn depends_on_files_only(&self, name: &str) -> bool {
        matches!(name, "Edit" | "MultiEdit" | "Write" | "NotebookEdit" | "Read" | "Glob" | "Grep" | "LS")
            || self.shared.tools.get(name).is_none()
    }

    /// The session's language servers, when they are on and this is the main agent. Rebuilt
    /// when the setting changed mid-session.
    fn language_servers(&mut self) -> Option<Arc<crate::lsp::Manager>> {
        let cfg = self.cfg.language_servers.clone().filter(|_| !self.cfg.is_subagent);
        match (&self.lsp, cfg) {
            (_, None) => self.lsp = None,
            (Some(m), Some(cfg)) if *m.config() == cfg => {}
            (_, Some(cfg)) => {
                let root = self.shared.tool_ctx.project_dir.clone();
                self.lsp = Some(Arc::new(crate::lsp::Manager::new(cfg, root)));
            }
        }
        self.lsp.clone()
    }

    /// Diagnostics after edits (GOALS pillar 3), told with the edit's result: a file it left
    /// unparseable ([`crate::diagnose`]), or, when that is on, what a language server reports
    /// ([`crate::lsp`]). Nothing is added when neither finds an error.
    async fn diagnose_edits(
        &mut self,
        calls: &[(String, String, Value)],
        results: &mut [crate::exec::CallResult],
        model: &str,
    ) {
        let root = self.shared.tool_ctx.project_dir.clone();
        let servers = self.language_servers();
        // Room for a server's errors: a share of the model's window (a fiftieth of its tokens,
        // in characters), so a long list doesn't crowd a small window and isn't cut short on a
        // large one.
        let room = usize::try_from(self.context_window(model) / 50).unwrap_or(usize::MAX).clamp(1_500, 20_000);
        for ((_, name, input), r) in calls.iter().zip(results.iter_mut()) {
            // A shell command that rewrote a file the server already knows: checked as an edit
            // of it would be.
            if name == "Bash" && r.denial.is_none() {
                let read_only = self.shared.tools.get("Bash").map(|t| t.is_read_only(input)).unwrap_or(true);
                if let (false, Some(servers)) = (read_only, &servers) {
                    for report in servers.check_changed().await {
                        self.system_event(
                            "diagnostics",
                            json!({"server": report.server, "errors": report.problems.len(), "after": "Bash"}),
                        );
                        let text = report.text(&root, room);
                        match &mut r.output.content {
                            kodact_types::ToolResultContent::Text(s) => s.push_str(&text),
                            kodact_types::ToolResultContent::Blocks(b) => b.push(ContentBlock::text(text.trim_start())),
                        }
                    }
                }
                continue;
            }
            if !matches!(name.as_str(), "Edit" | "MultiEdit" | "Write") || r.output.is_error || r.denial.is_some() {
                continue;
            }
            let Some(raw) = input.get("file_path").and_then(Value::as_str) else { continue };
            let path = kodact_tools::expand_path(raw, &root);
            let shown = path.strip_prefix(&root).unwrap_or(&path).display().to_string();
            // The file before the edit, when the tool gave it: what the formatter and the
            // language server compare the edit with.
            let st = r.output.structured.as_ref();
            let created = st.and_then(|s| s.get("type")).and_then(Value::as_str) == Some("create");
            let original = st.and_then(|s| s.get("originalFile")).and_then(Value::as_str).map(str::to_string);
            let mut formatted = String::new();
            if let Some(cfg) = &self.cfg.formatters {
                let done = crate::format::format(cfg, &root, &path, original.as_deref(), created).await;
                if let Some(f) = done.filter(|f| std::fs::write(&path, &f.text).is_ok()) {
                    // Still the model's own change: no new read is asked for before the next edit.
                    self.shared.tool_ctx.files.record_write(&path);
                    self.system_event("formatted", json!({"file": shown, "formatter": f.formatter, "lines": f.lines}));
                    formatted = f.note(&shown);
                }
            }
            let parse = if self.cfg.edit_diagnostics { crate::diagnose::check(&path).await } else { None };
            let found = match (parse, &servers) {
                (Some(d), _) => {
                    self.system_event("diagnostics", json!({"file": shown, "parser": d.parser}));
                    Some(d.text(&shown))
                }
                // A file that parses: what a compiler would say of it, beyond what it said
                // before the edit.
                (None, Some(servers)) => {
                    let baseline = if created { Some("") } else { original.as_deref() };
                    servers.check(&path, baseline).await.map(|report| {
                        self.system_event(
                            "diagnostics",
                            json!({"file": shown, "server": report.server, "errors": report.problems.len()}),
                        );
                        report.text(&root, room)
                    })
                }
                (None, None) => None,
            };
            let text = format!("{formatted}{}", found.unwrap_or_default());
            if text.is_empty() {
                continue;
            }
            match &mut r.output.content {
                kodact_types::ToolResultContent::Text(s) => s.push_str(&text),
                kodact_types::ToolResultContent::Blocks(b) => b.push(ContentBlock::text(text.trim_start())),
            }
        }
    }

    fn verifying(&self) -> bool {
        self.cfg.verify.is_some() && !self.cfg.is_subagent
    }

    /// The conversation was rewritten (compaction, rewind, `/clear`): the model no longer sees
    /// earlier tool results. Forget them where KodAct tracks them, so re-reading a file is neither
    /// refused as unread-before-write nor called a loop by the guard.
    fn forget_seen_results(&mut self) {
        self.shared.tool_ctx.files.forget_all_views();
        self.guard = Default::default();
    }

    /// The verification loop's view of the files: the worktree's files in a git repository,
    /// plus the files written this turn (so a shell rewrite of one is seen outside git too).
    /// How much a file read may bring in (field test M6): the room the context window has left
    /// after the conversation and a reply (at most a quarter of the window), shared among this batch's reads, never under 8 KB
    /// (a read too small to use is a wasted call; compaction makes room after it).
    fn set_read_room(&self, model: &str, calls: &[(String, String, Value)]) {
        let reads = calls.iter().filter(|(_, name, _)| name == "Read").count().max(1);
        let window = self.compact_window(model);
        let reply = u64::from(self.output_cap.unwrap_or_else(|| self.base_output_cap(model))).min(window / 4);
        let room = window.saturating_sub(self.projected_context_tokens()).saturating_sub(reply);
        let bytes = usize::try_from(room).unwrap_or(usize::MAX).saturating_mul(kodact_compact::BYTES_PER_TOKEN) / reads;
        self.shared.tool_ctx.read_room.store(bytes.max(8 << 10), std::sync::atomic::Ordering::Relaxed);
    }

    /// The worktree as it is now becomes what shell changes are measured from: at the turn's
    /// start and after each check.
    async fn refresh_verify_baseline(&mut self) {
        self.verify.fingerprint = self.worktree_fingerprint().await;
        let dir = self.shared.tool_ctx.project_dir.clone();
        self.verify.files = tokio::task::spawn_blocking(move || kodact_git::worktree_files(&dir)).await.ok().flatten();
    }

    async fn worktree_fingerprint(&self) -> Option<u64> {
        let dir = self.shared.tool_ctx.project_dir.clone();
        let written = self.shared.history.writes_since(0);
        tokio::task::spawn_blocking(move || kodact_git::worktree_fingerprint(&dir, &written)).await.ok().flatten()
    }

    /// Note checks and possible shell writes among the calls just run.
    /// The project's check commands for this turn: the configured or detected ones, and with
    /// `nudges.namedChecks`, the checks the person's request names (first: they asked for them).
    fn check_commands(&self) -> Vec<String> {
        let mut out: Vec<String> = vec![];
        if self.cfg.reminders && self.cfg.nudges.named_checks {
            let root = &self.shared.tool_ctx.project_dir;
            out.extend(self.named.commands.iter().filter(|c| crate::verify::named_check(c, root)).cloned());
        }
        for c in self.cfg.verify.iter().flat_map(|v| v.commands.iter()) {
            if !out.contains(c) {
                out.push(c.clone());
            }
        }
        out
    }

    async fn track_verification(&mut self, calls: &[(String, String, Value)], results: &[crate::exec::CallResult]) {
        let Some(mut vc) = self.cfg.verify.clone() else { return };
        vc.commands = self.check_commands();
        let mut refresh = false;
        for ((_, name, input), r) in calls.iter().zip(results) {
            // A file read back: plain data read after its last change has been checked.
            if r.denial.is_none() && !r.output.is_error {
                if name == "Read" {
                    if let Some(p) = input.get("file_path").and_then(Value::as_str) {
                        self.verify.read_back.push((p.to_string(), r.writes_after));
                    }
                } else if name == "Bash" {
                    let command = input.get("command").and_then(Value::as_str).unwrap_or_default();
                    for f in crate::verify::files_viewed(command) {
                        self.verify.read_back.push((f, r.writes_after));
                    }
                }
            }
            if name != "Bash"
                || r.denial.is_some()
                || input.get("run_in_background").and_then(Value::as_bool) == Some(true)
            {
                continue;
            }
            let command = input.get("command").and_then(Value::as_str).unwrap_or_default();
            let changed = self.shared.history.writes_since(0);
            // A command whose own program isn't installed (exit 127) ran nothing: it checked
            // nothing and changed nothing, so it neither fails the last check nor unchecks it.
            let shell = r.output.structured.as_ref();
            let exit = shell.and_then(|s| s.get("exitCode")).and_then(Value::as_i64);
            let stderr = shell.and_then(|s| s.get("stderr")).and_then(Value::as_str).unwrap_or_default();
            if crate::verify::program_not_found(command, exit, stderr) {
                continue;
            }
            // Every compile is remembered, passing or not (`gcc -o app app.c && ./test.sh` fails
            // for its test as often as for the build): a later run of its program is a check
            // while the program is newer than its sources.
            if let Some(b) = crate::verify::built_program(command, &self.shared.tool_ctx.project_dir) {
                self.verify.programs.retain(|p| p.program != b.program);
                self.verify.programs.push(b);
            }
            let check = self.is_check_run(command, &vc.commands, &changed);
            // A command that outlived its timeout runs on in the background: a check counts when
            // it exits (`background_exits`).
            if let Some(id) =
                r.output.structured.as_ref().and_then(|s| s.get("backgroundTaskId")).and_then(Value::as_str)
            {
                if check {
                    self.verify.pending.push((id.to_string(), command.to_string(), r.writes_after));
                } else if !self.shared.tools.get("Bash").map(|t| t.is_read_only(input)).unwrap_or(true) {
                    self.verify.shell_may_have_changed = true;
                }
                continue;
            }
            // Running the program a passing build made: it has been seen to work, or not.
            if self.verify.built.as_ref().is_some_and(|(_, a)| crate::verify::runs_artifact(command, a)) {
                self.verify.built = None;
            }
            if check {
                // A 0 from `pytest | tail` or `make test; echo done` is the last command's, not
                // the check's: it ran, and nothing is claimed (or saved as passing) from it.
                let hidden = !r.output.is_error && self.hides_result(command, &vc.commands, &changed);
                if !r.output.is_error && !hidden {
                    self.save_passing(command).await;
                }
                self.verify.write_mark = r.writes_after;
                self.verify.shell_may_have_changed = false;
                self.verify.last_check = Some((command.to_string(), r.output.is_error));
                self.verify.last_hidden = hidden;
                // A passing build is remembered until its program runs; any other passing check
                // (tests, a run of the program) stands on its own.
                if !r.output.is_error {
                    // `gcc -o app app.c && ./app` builds and runs it in one go.
                    self.verify.built = crate::verify::built_artifact(command)
                        .filter(|a| !crate::verify::runs_artifact(command, a))
                        .map(|a| (command.to_string(), a));
                }
                refresh = true;
            } else if !self.shared.tools.get("Bash").map(|t| t.is_read_only(input)).unwrap_or(true)
                && !crate::verify::leaves_files_alone(command)
            {
                self.verify.shell_may_have_changed = true;
            }
        }
        if refresh {
            self.refresh_verify_baseline().await;
        }
    }

    /// Is this Bash command a check: one by [`crate::verify::is_check`], or a run of a program
    /// this turn compiled that is newer than its sources and than every file the turn changed
    /// (`./cli_tool weights.json image.png`, a script naming its path)? An older one is a stale
    /// build: running it shows nothing about the change.
    fn is_check_run(&self, command: &str, configured: &[String], changed: &[std::path::PathBuf]) -> bool {
        crate::verify::is_check(command, configured, changed) || self.runs_counted(command, changed)
    }

    /// Does `text` run what counts as a check where it stands, beyond what [`crate::verify::is_check`]
    /// reads from the words: a program this turn compiled that is current ([`Self::runs_built`]),
    /// or a shell script with a line that checks a changed file ([`crate::verify::runs_script_naming`])?
    fn runs_counted(&self, text: &str, changed: &[std::path::PathBuf]) -> bool {
        self.runs_built(text, changed)
            || crate::verify::runs_script_naming(text, &self.shared.tool_ctx.project_dir, changed)
    }

    /// Does `text` (a command, or a part of one) run a program this turn compiled that is still
    /// newer than its sources and the turn's changes?
    fn runs_built(&self, text: &str, changed: &[std::path::PathBuf]) -> bool {
        let project = &self.shared.tool_ctx.project_dir;
        self.verify.programs.iter().any(|b| b.is_current(changed) && b.run_by(text, project))
    }

    /// Does this check command hide the check's exit code ([`crate::verify::hides_result`]),
    /// a run of a program the turn built counting as a check where it stands in the command?
    fn hides_result(&self, command: &str, configured: &[String], changed: &[std::path::PathBuf]) -> bool {
        crate::verify::hides_result_with(command, configured, changed, &|text: &str| self.runs_counted(text, changed))
    }

    /// Where the turn's changes stand now (`None` when the verification loop is off): what the
    /// reminder is decided on, and what the result reports.
    async fn verification_state(&self) -> Option<crate::verify::Verified> {
        use crate::verify::Verified;
        if !self.verifying() {
            return None;
        }
        let writes = self.shared.history.writes_len();
        let root = &self.shared.tool_ctx.project_dir;
        let history = &self.shared.history;
        let read_since_change = |p: &std::path::Path| {
            crate::verify::is_data_file(p) && {
                let last = history.last_write_len(p);
                self.verify.read_back.iter().any(|(arg, at)| *at >= last && crate::verify::names_file(p, arg))
            }
        };
        let files: Vec<String> = history
            .writes_since(self.verify.write_mark)
            .iter()
            .filter(|p| !read_since_change(p))
            .map(|p| p.strip_prefix(root).unwrap_or(p).display().to_string())
            .collect();
        let mut shell = files.is_empty()
            && self.verify.shell_may_have_changed
            && self.verify.fingerprint.is_some()
            && self.worktree_fingerprint().await != self.verify.fingerprint;
        let mut files = files;
        // Shell changes count when they touched code: removing a build folder or rewriting a
        // log asks for no check (field test M4). Where the files can't be listed (no git), any
        // change counts, as before.
        if shell {
            if let Some(before) = self.verify.files.clone() {
                let dir = root.clone();
                let now = tokio::task::spawn_blocking(move || kodact_git::worktree_files(&dir)).await.ok().flatten();
                if let Some(now) = now {
                    files = kodact_git::changed_between(&before, &now)
                        .into_iter()
                        .filter(|f| crate::verify::is_source_change(f))
                        .collect();
                    shell = !files.is_empty();
                }
            }
        }
        Some(if !files.is_empty() || shell {
            Verified::Unchecked { files, shell }
        } else {
            match &self.verify.last_check {
                Some((command, true)) => Verified::Failed { command: command.clone() },
                Some((command, false)) if self.verify.last_hidden => Verified::Ran { command: command.clone() },
                Some((command, false)) => Verified::Passed { command: command.clone() },
                None if writes > 0 => Verified::ReadBack,
                None => Verified::NoChanges,
            }
        })
    }

    /// Did this step make progress (what `nudges.adaptiveEffort` follows)? A file the request
    /// names changed on disk (by any tool, a script's output included), or a check passed. When
    /// the request asks for no new file, any file written counts too, and when it names no file
    /// at all, so does a shell command that changed something. Helper scripts and scratch files
    /// written while the files the request asks for don't exist yet are not progress. A failed
    /// or refused call made nothing.
    fn made_progress(
        &self,
        calls: &[(String, String, Value)],
        results: &[crate::exec::CallResult],
        writes_before: usize,
        changed_named: &[String],
    ) -> bool {
        let configured = self.check_commands();
        let changed = self.shared.history.writes_since(0);
        // A check that passed, or (no file named) a command that changed something.
        let ran = calls.iter().zip(results).any(|((_, name, input), r)| {
            if name != "Bash" || r.denial.is_some() || r.output.is_error {
                return false;
            }
            let command = input.get("command").and_then(Value::as_str).unwrap_or_default();
            self.is_check_run(command, &configured, &changed)
                || (!self.named.names_files()
                    && !self.shared.tools.get("Bash").map(|t| t.is_read_only(input)).unwrap_or(true))
        });
        // Or a write: to a file the request names (by any tool), or, when it asks for no new
        // file, to any file an edit tool wrote.
        ran || !changed_named.is_empty()
            || (!self.watched.asks_for_new() && !self.shared.history.writes_since(writes_before).is_empty())
    }

    /// Shell output held against the limits the request states (`nudges.limitVerdicts`), and a
    /// result meeting all of them noted while the files the request asks for are unchanged
    /// (`nudges.staleDeliverables`).
    fn judge_limits(
        &mut self,
        calls: &[(String, String, Value)],
        results: &mut [crate::exec::CallResult],
        step: u32,
        named_changed: bool,
    ) {
        let (verdicts_on, stale_on) = (self.cfg.nudges.limit_verdicts, self.cfg.nudges.stale_deliverables);
        if !self.cfg.reminders || self.cfg.is_subagent || !(verdicts_on || stale_on) || self.limits.is_empty() {
            return;
        }
        let limits = std::mem::take(&mut self.limits);
        for ((_, name, input), r) in calls.iter().zip(results.iter_mut()) {
            if name != "Bash" || r.denial.is_some() {
                continue;
            }
            let command = input.get("command").and_then(Value::as_str).unwrap_or_default();
            let measured = crate::limits::measurements(&r.output.text_content());
            let judged: Vec<(crate::limits::Verdict, &crate::limits::Measured)> =
                measured.iter().filter_map(|m| limits.judge(m, command).map(|v| (v, m))).collect();
            if judged.is_empty() {
                continue;
            }
            // A command that names a file the request asks for measured that file: nothing unsaved.
            if stale_on
                && self.named.names_files()
                && !named_changed
                && self.unsaved.is_none()
                && !self.watched.named_in(command)
            {
                if let Some((v, _)) = judged.iter().find(|(v, _)| v.all_met()) {
                    self.unsaved = Some((step, command.to_string(), v.line.clone(), v.scope.clone()));
                }
            }
            if !verdicts_on {
                continue;
            }
            let scoped: Vec<(Option<String>, &crate::limits::Measured)> =
                judged.iter().map(|(v, m)| (v.scope.clone(), *m)).collect();
            let globals = limits.global_counts(&scoped);
            let verdicts: Vec<crate::limits::Verdict> = judged.iter().map(|(v, _)| v.clone()).collect();
            self.system_event(
                "nudge",
                json!({
                    "kind": crate::nudges::Nudge::LimitVerdict.as_str(),
                    "lines": verdicts.len(),
                    "met": verdicts.iter().filter(|v| v.all_met()).count(),
                    "across": globals.iter().map(|(g, _)| g.name.clone()).collect::<Vec<_>>(),
                }),
            );
            let text = crate::limits::text(&verdicts, &globals);
            match &mut r.output.content {
                kodact_types::ToolResultContent::Text(s) => s.push_str(&text),
                kodact_types::ToolResultContent::Blocks(blocks) => blocks.push(ContentBlock::text(text.trim_start())),
            }
        }
        self.limits = limits;
    }

    /// A file the request states a size limit for went over it in this step (`nudges.constraints`):
    /// said with the result of the call that wrote it, while the model can still act on it, not
    /// only before the turn ends (a run cut by its time limit never gets there). Three times a
    /// turn per file at most.
    fn size_limits_told(
        &mut self,
        calls: &[(String, String, Value)],
        results: &mut [crate::exec::CallResult],
        changed: &[String],
    ) {
        /// Notes per file a turn: one for each of the first few writes that leave it too large.
        const MAX_PER_FILE: u32 = 3;
        if !self.cfg.reminders || self.cfg.is_subagent || !self.cfg.nudges.constraints || changed.is_empty() {
            return;
        }
        let project = self.shared.tool_ctx.project_dir.clone();
        for (file, size, max, said) in self.named.over_limit(&project) {
            if !changed.contains(&file) || self.size_told.get(&file).copied().unwrap_or(0) >= MAX_PER_FILE {
                continue;
            }
            *self.size_told.entry(file.clone()).or_default() += 1;
            self.system_event(
                "nudge",
                json!({"kind": crate::nudges::Nudge::SizeLimit.as_str(), "file": file, "size": size, "limit": max}),
            );
            // The call that wrote it: a file tool on that path, else a shell command naming it,
            // else the step's last call (a script it ran wrote the file).
            let path = if std::path::Path::new(&file).is_absolute() {
                std::path::PathBuf::from(&file)
            } else {
                project.join(&file)
            };
            let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| file.clone());
            let wrote = calls.iter().position(|(_, tool, input)| {
                matches!(tool.as_str(), "Write" | "Edit" | "MultiEdit" | "NotebookEdit")
                    && ["file_path", "notebook_path"].iter().filter_map(|k| input.get(*k).and_then(Value::as_str)).any(
                        |p| {
                            let p = std::path::Path::new(p);
                            (if p.is_absolute() { p.to_path_buf() } else { project.join(p) }) == path
                        },
                    )
            });
            let named_by = || {
                calls.iter().rposition(|(_, tool, input)| {
                    tool == "Bash" && input.get("command").and_then(Value::as_str).is_some_and(|c| c.contains(&name))
                })
            };
            let Some(at) = wrote.or_else(named_by).or(calls.len().checked_sub(1)) else { continue };
            let text = format!(
                "\n\n<system-reminder>\n`{file}` is now {size} bytes; the request says {said} ({max} bytes at most): \
                 {} bytes over.\n</system-reminder>",
                size - max
            );
            match &mut results[at].output.content {
                kodact_types::ToolResultContent::Text(s) => s.push_str(&text),
                kodact_types::ToolResultContent::Blocks(blocks) => blocks.push(ContentBlock::text(text.trim_start())),
            }
        }
    }

    /// A result met every limit for its row some steps ago and the files the request asks for
    /// haven't changed since (`nudges.staleDeliverables`): twice a turn at most, and once more
    /// when the model would finish.
    fn stale_note(&mut self, step: u32, at_end: bool) -> Option<String> {
        /// Steps after such a result before it is called unsaved: time to write it.
        const STALE_AFTER: u32 = 3;
        if !self.cfg.reminders || self.cfg.is_subagent || !self.cfg.nudges.stale_deliverables {
            return None;
        }
        let (at, command, line, scope) = self.unsaved.clone()?;
        let due = if at_end { !self.stale_end_told } else { self.stale_told < 2 && step >= at + STALE_AFTER };
        if !due {
            return None;
        }
        if at_end {
            self.stale_end_told = true;
        } else {
            self.stale_told += 1;
            // Said again only after as many more steps.
            self.unsaved = Some((step, command.clone(), line.clone(), scope.clone()));
        }
        let files = self.watched.names_for(scope.as_deref());
        self.system_event(
            "nudge",
            json!({
                "kind": crate::nudges::Nudge::StaleDeliverable.as_str(),
                "steps": step.saturating_sub(at),
                "files": files,
                "at_end": at_end,
            }),
        );
        let row = scope.map(|s| format!(" for {s}")).unwrap_or_default();
        let files = files.iter().map(|f| format!("`{f}`")).collect::<Vec<_>>().join(", ");
        Some(format!(
            "<system-reminder>\n`{command}` printed a result that meets every limit the request states{row}:\n    {line}\n\
             {files} have not changed since. If it is the best result so far, write it to the file now, so the \
             file holds it whatever happens next. Ignore this if the file already holds it.\n</system-reminder>"
        ))
    }

    /// Before a shell command that may write runs: the files it names (`nudges.shellEdit`).
    fn shell_edit_before(&self, name: &str, input: &Value) -> Option<crate::shell_edit::Before> {
        if name != "Bash" || !self.cfg.reminders || self.cfg.is_subagent || !self.cfg.nudges.shell_edit {
            return None;
        }
        if self.shared.tools.get("Bash").map(|t| t.is_read_only(input)).unwrap_or(true)
            || input.get("run_in_background").and_then(Value::as_bool) == Some(true)
        {
            return None;
        }
        let command = input.get("command").and_then(Value::as_str)?;
        Some(crate::shell_edit::Before::note(command, &self.shared.tool_ctx.project_dir)).filter(|b| !b.is_empty())
    }

    /// After shell commands that changed files: a changed file that no longer parses is told
    /// with the command's result, and the first time in a turn, that Edit suits careful changes.
    async fn shell_edits_parse(
        &mut self,
        calls: &[(String, String, Value)],
        results: &mut [crate::exec::CallResult],
        before: &[Option<crate::shell_edit::Before>],
    ) {
        let root = self.shared.tool_ctx.project_dir.clone();
        for ((_, r), b) in calls.iter().zip(results.iter_mut()).zip(before) {
            let Some(b) = b else { continue };
            if r.denial.is_some() {
                continue;
            }
            for path in b.changed() {
                let Some(d) = crate::diagnose::check(&path).await else { continue };
                let shown = path.strip_prefix(&root).unwrap_or(&path).display().to_string();
                let mut text = d.text(&shown);
                if !self.shell_edit_told {
                    self.shell_edit_told = true;
                    self.system_event(
                        "nudge",
                        json!({"kind": crate::nudges::Nudge::ShellEdit.as_str(), "file": shown, "parser": d.parser}),
                    );
                    text.push_str(&crate::shell_edit::suggestion(&shown));
                }
                match &mut r.output.content {
                    kodact_types::ToolResultContent::Text(s) => s.push_str(&text),
                    kodact_types::ToolResultContent::Blocks(blocks) => {
                        blocks.push(ContentBlock::text(text.trim_start()))
                    }
                }
            }
        }
    }

    /// After a check passed with changes since the last saved passing version: save this one
    /// with the Checkpoint tool (`nudges.passingSnapshots`). Saving only: KodAct never
    /// restores it by itself.
    async fn save_passing(&mut self, command: &str) {
        if !self.cfg.reminders || self.cfg.is_subagent || !self.cfg.nudges.passing_snapshots {
            return;
        }
        let writes = self.shared.history.writes_len();
        if writes == 0 || self.passing.as_ref().is_some_and(|(_, _, at)| *at == writes) {
            return;
        }
        let Some(tool) = self.shared.tools.get("Checkpoint") else { return };
        let ctx = &self.shared.tool_ctx;
        let Some(label) = (1..=99)
            .map(|n| format!("passing-{n}"))
            .find(|l| tool.validate(&json!({"action": "save", "label": l}), ctx).is_ok())
        else {
            return;
        };
        let out = tool.call(json!({"action": "save", "label": label}), ctx).await;
        if out.is_error {
            return;
        }
        self.system_event("passing_snapshot", json!({"label": label, "command": command}));
        // One passing version is kept: the newest. The one before it is dropped, so a long
        // session doesn't leave a snapshot (and, in a repository, a ref) per passing check.
        let saved = label.clone();
        if let Some((old, ..)) = self.passing.replace((label, command.to_string(), writes)) {
            // The one before may be gone already (a restore to an earlier checkpoint removes the
            // ones saved after it) and its label taken by this one: never drop the one just saved.
            if old != saved {
                kodact_tools::builtin::drop_checkpoint(&self.shared.tool_ctx, &old);
            }
        }
    }

    /// Where the passing version is, when the files have changed since and the last check
    /// failed: for the model before it finishes, and for the result of a run cut by its limit.
    fn passing_note(&self) -> Option<String> {
        let (label, passed, at) = self.passing.as_ref()?;
        let (failed, true) = self.verify.last_check.as_ref()? else { return None };
        (self.shared.history.writes_len() > *at).then(|| {
            format!(
                "The version that passed `{passed}` is saved as checkpoint `{label}`; the files now fail `{failed}`. \
                 `Checkpoint` with action `restore` and label `{label}` brings that version back."
            )
        })
    }

    /// The answer to a lone Finish whose claim lists requirements it doesn't show met (unattended
    /// runs): once a turn, and, in a run with a time limit, only while more than its last fifth
    /// is left (the share where the clock stops too), with the time used and left. Without a
    /// limit there is time for another try. The claim is dropped like any sent back.
    fn unmet_note(&mut self, refused: bool) -> Option<String> {
        if !self.cfg.reminders || !self.cfg.autonomous || self.cfg.is_subagent || refused || self.unmet_told {
            return None;
        }
        let claim = self.pending_finish.as_ref()?;
        let unlisted = claim["requirements"].as_array().is_none_or(|r| r.is_empty());
        let unmet = crate::finish::unmet(claim);
        if unmet.is_empty() && !unlisted {
            return None;
        }
        let clock = match self.cfg.time_limit.as_ref() {
            Some(t) if t.remaining() <= (t.total / 5).max(Duration::from_secs(60)) => return None,
            Some(t) => {
                let used = t.started.elapsed();
                Some(format!(
                    "Time: {} of {} used, {} left.",
                    clock_time(used),
                    clock_time(t.total),
                    clock_time(Duration::from_secs(t.total.as_secs().saturating_sub(used.as_secs())))
                ))
            }
            None => None,
        };
        self.unmet_told = true;
        if unlisted {
            self.system_event("verification", json!({"kind": "no_requirements"}));
            self.notice(NoticeLevel::Info, "The finish lists no requirements: asking the model to list them.");
            return Some(crate::finish::unlisted_note(clock.as_deref()));
        }
        let listed: Vec<&str> = unmet.iter().map(|(r, _, _)| r.as_str()).collect();
        self.system_event("verification", json!({"kind": "unmet_requirements", "unmet": listed}));
        self.notice(NoticeLevel::Info, "The finish lists requirements not shown met: asking the model to meet them.");
        Some(crate::finish::unmet_note(&unmet, clock.as_deref()))
    }

    /// The separate check of a Finish that claims `verified`: once a turn, unattended, while more
    /// than the last fifth of the time is left. Only an explicit "not met" sends the model back;
    /// a check that fails or can't be read lets the claim stand (the check must never cost a run
    /// that would have passed).
    async fn finish_check_note(
        &mut self,
        model: &str,
        cancel: &CancellationToken,
        turn: &mut TurnAcc,
    ) -> Option<String> {
        if !self.cfg.finish_check
            || !self.cfg.reminders
            || !self.cfg.autonomous
            || self.cfg.is_subagent
            || self.finish_checked
            || self.turn_request.trim().is_empty()
        {
            return None;
        }
        if self.pending_finish.as_ref()?["verified"] != true {
            return None;
        }
        if let Some(t) = self.cfg.time_limit.as_ref() {
            if t.remaining() <= (t.total / 5).max(Duration::from_secs(60)) {
                return None;
            }
        }
        self.finish_checked = true;
        let transcript = crate::judge::evaluator_transcript(&self.state.messages);
        let state = self.verification_state().await;
        let harness =
            crate::judge::harness_note(state.as_ref(), &self.watched.describe_missing(&self.watched.still_missing()));
        let user = format!(
            "Goal: the request below is done as stated, every requirement it names met.\n\nRequest:\n{}\n\n\
             Transcript:\n{transcript}{harness}",
            self.turn_request.trim()
        );
        let check_model = self.cfg.check_model.clone().unwrap_or_else(|| model.to_string());
        let max_tokens = self.side_reply_cap(&check_model, crate::judge::EVALUATOR_PROMPT.len() + user.len());
        let boxes = self.finish_check_boxes();
        let budget = self.finish_check_budget();
        let started = Instant::now();
        // The first attempt timed out before any content streamed.
        let mut nothing_streamed = false;
        let (mut attempts, mut output_tokens) = (0u32, 0u64);
        // The tail of the reasoning of an attempt that ran out of time or gave no verdict.
        let mut notes: Option<String> = None;
        let (text, cut_off) = loop {
            attempts += 1;
            let again = attempts > 1;
            let mut content = vec![ContentBlock::text(user.clone())];
            if again {
                content.push(ContentBlock::text(crate::finish::reask_note(notes.as_deref())));
            }
            let req = MessagesRequest {
                model: check_model.clone(),
                max_tokens,
                messages: vec![Message::user(content)],
                system: vec![kodact_types::SystemBlock::text(crate::judge::EVALUATOR_PROMPT)],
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
            let t0 = Instant::now();
            let (wait, think, hard) = if again {
                Self::finish_check_reask(boxes, nothing_streamed, budget, started.elapsed())
            } else {
                boxes[0]
            };
            let answer =
                kodact_api::complete_timed(self.shared.provider.as_ref(), req, cancel, wait, think, hard).await;
            turn.api_ms += t0.elapsed().as_millis() as u64;
            let record = |verdict: &str, reason: String, extra: Value, secs: f64, tokens: u64| {
                let mut v = json!({
                    "kind": "finish_check", "verdict": verdict, "reason": reason, "max_tokens": max_tokens,
                    "secs": (secs * 10.0).round() / 10.0, "output_tokens": tokens, "attempts": attempts,
                });
                if let (Some(o), Some(e)) = (v.as_object_mut(), extra.as_object()) {
                    o.extend(e.clone());
                }
                v
            };
            let msg = match answer {
                Ok(kodact_api::Timed::Done(m)) => m,
                Ok(kodact_api::Timed::TimedOut(partial)) => {
                    // What streamed before the box ran out: its reasoning's tail goes into the
                    // re-ask, and its tokens (the endpoint's count when it sent one) are counted.
                    let seen = partial.as_ref().map(reasoning_tail_and_tokens).unwrap_or_default();
                    output_tokens += seen.1;
                    if let Some(p) = &partial {
                        self.record_usage(&check_model, &timed_out_usage(p), turn);
                    }
                    nothing_streamed = partial.as_ref().is_none_or(|p| p.content.is_empty());
                    notes = seen.0;
                    if again || boxes[1].1.is_zero() {
                        let secs = started.elapsed().as_secs_f64();
                        let reason = format!(
                            "the check passed its time box ({} s, then {} s of reasoning; at most {} s and {} s \
                             in all) without a verdict",
                            boxes[0].1.as_secs(),
                            boxes[1].1.as_secs(),
                            boxes[0].2.as_secs(),
                            boxes[1].2.as_secs()
                        );
                        self.system_event("verification", record("timeout", reason, json!({}), secs, output_tokens));
                        return None;
                    }
                    continue;
                }
                Err(e) => {
                    let secs = started.elapsed().as_secs_f64();
                    self.system_event("verification", record("error", e.to_string(), json!({}), secs, output_tokens));
                    return None;
                }
            };
            self.record_usage(&check_model, &msg.usage, turn);
            output_tokens += msg.usage.output_tokens;
            let text: String = msg.content.iter().filter_map(|b| b.as_text()).collect::<Vec<_>>().join("");
            let cut_off = msg.stop_reason == Some(kodact_types::StopReason::MaxTokens);
            let unreadable = matches!(crate::judge::parse_verdict(&text).0, crate::judge::Verdict::Unclear);
            if !unreadable || again || boxes[1].1.is_zero() {
                break (text, cut_off);
            }
            notes = reasoning_tail_and_tokens(&msg).0;
        };
        let secs = started.elapsed().as_secs_f64();
        let record = |verdict: &str, reason: String, cut_off: bool| {
            json!({
                "kind": "finish_check", "verdict": verdict, "reason": reason, "max_tokens": max_tokens,
                "cut_off": cut_off, "secs": (secs * 10.0).round() / 10.0, "output_tokens": output_tokens,
                "attempts": attempts,
            })
        };
        // Only the checker's explicit "not met" sends the model back. A parse fallback (an answer
        // cut off by the cap, a met without evidence) is recorded and lets the claim stand; a
        // verdict the cap cut off says so, since it means the check judged nothing.
        let Some(reason) = crate::judge::explicit_not_met(&text) else {
            let (verdict, mut reason) = crate::judge::parse_verdict(&text);
            let label = match verdict {
                crate::judge::Verdict::Met => "met",
                crate::judge::Verdict::Impossible => "impossible",
                crate::judge::Verdict::NotMet | crate::judge::Verdict::Unclear => "unclear",
            };
            if cut_off && label == "unclear" {
                reason = format!("{reason}: the reply reached its {max_tokens}-token cap before a verdict");
            }
            self.system_event("verification", record(label, reason, cut_off));
            return None;
        };
        self.system_event("verification", record("not_met", reason.clone(), false));
        self.notice(NoticeLevel::Info, format!("The finish check found the request not met yet: {reason}"));
        Some(crate::finish::check_note(&reason))
    }

    /// The limits of the finish check's two attempts, each as (the wait for the first content, the
    /// box for the reasoning after it, the outer limit on the whole attempt). The wait and the box
    /// count what the model does, as the main loop's time-box does: the check's prompt is the whole
    /// transcript, uncached, and reading it can take minutes on a large window before anything
    /// streams, so that time is in the wait, never in the box. Once the answer's text has started
    /// only the outer limit applies ([`kodact_api::complete_timed`]): it cuts even text, so an
    /// endpoint that streams its reasoning as plain text is bounded too.
    ///
    /// The box is [`Self::thinking_limit`], the run's own pace for a reply (so a fast model gets a
    /// short one and a slow one a long one, never under the floor); the wait is twice that, and the
    /// outer limit leaves the answer [`CHECK_ANSWER_BOXES`] boxes more: 2 + 1 + 2 = 5 boxes. The
    /// second attempt, which asks only for the JSON verdict, has the same proportions on half the
    /// box: 2.5 boxes; when the first timed out before anything streamed, it waits as long as the
    /// first did ([`Self::finish_check_reask`]). A strong model on a big window reads its prompt in
    /// the wait and answers inside the box: the limits stay out of its way, and cost nothing on a
    /// check that answers. At worst the check takes 5 + 2.5 = 7.5 boxes, or 5 + 4.5 = 9.5 when the
    /// re-ask keeps the first wait; with a time limit, never more than a quarter of what was left
    /// of it when the check started ([`Self::finish_check_budget`]): the first attempt's outer
    /// limit is two thirds of that at most, and the second's what is left of it.
    pub(crate) fn finish_check_boxes(&self) -> [(Duration, Duration, Duration); 2] {
        let thinking = self.thinking_limit();
        let at = |think: Duration| (think * 2, think, think * (3 + CHECK_ANSWER_BOXES));
        let mut attempts = [at(thinking), at(thinking / 2)];
        if let Some(all) = self.finish_check_budget() {
            let budgets = [all * 2 / 3, all - all * 2 / 3];
            for (attempt, budget) in attempts.iter_mut().zip(budgets) {
                if attempt.2 > budget {
                    // The same proportions within the budget.
                    *attempt = at(budget / (3 + CHECK_ANSWER_BOXES));
                    attempt.2 = budget;
                }
            }
        }
        attempts
    }

    /// With a time limit, the most the finish check may take in all: a quarter of the time left.
    fn finish_check_budget(&self) -> Option<Duration> {
        self.cfg.time_limit.as_ref().map(|t| t.remaining() / 4)
    }

    /// The limits of the finish check's re-ask, `spent` into the check. A first attempt that timed
    /// out before any content streamed was still reading its prompt, and the re-ask's prompt is
    /// the same: it gets the first attempt's wait, not half, with the outer limit grown by the
    /// difference. Always within what is left of the check's budget.
    pub(crate) fn finish_check_reask(
        boxes: [(Duration, Duration, Duration); 2],
        nothing_streamed: bool,
        budget: Option<Duration>,
        spent: Duration,
    ) -> (Duration, Duration, Duration) {
        let (mut wait, think, mut hard) = boxes[1];
        if nothing_streamed && boxes[0].0 > wait {
            hard += boxes[0].0 - wait;
            wait = boxes[0].0;
        }
        if let Some(budget) = budget {
            hard = hard.min(budget.saturating_sub(spent));
        }
        (wait.min(hard), think.min(hard), hard)
    }

    /// The note for an unattended reply that ends in plain text after the turn did work: once a
    /// turn, while more than the last fifth of the time is left, and only where Finish is offered.
    fn finish_missing_note(&mut self, refused: bool, tool_calls: u32) -> Option<String> {
        if !self.cfg.reminders
            || !self.cfg.autonomous
            || self.cfg.is_subagent
            || refused
            || self.finish_asked
            || self.pending_finish.is_some()
            || tool_calls == 0
            || self.shared.tools.get(crate::finish::NAME).is_none()
        {
            return None;
        }
        if let Some(t) = self.cfg.time_limit.as_ref() {
            if t.remaining() <= (t.total / 5).max(Duration::from_secs(60)) {
                return None;
            }
        }
        self.finish_asked = true;
        self.system_event("verification", json!({"kind": "no_finish"}));
        Some(crate::finish::FINISH_MISSING.to_string())
    }

    /// The reminder to send before the turn may end, if one is due.
    async fn verification_reminder(&mut self) -> Option<String> {
        let mut vc = self.cfg.verify.clone()?;
        vc.commands = self.check_commands();
        if self.cfg.is_subagent || self.verify.reminders >= vc.max_reminders {
            return None;
        }
        let writes = self.shared.history.writes_len();
        let changed_this_turn = writes > 0 || self.verify.shell_may_have_changed;
        if !changed_this_turn || self.shared.tools.get("Bash").is_none() {
            return None;
        }
        // Checks that can't run make a reminder a wasted call.
        let probe = vc.commands.first().cloned().unwrap_or_else(|| "true".into());
        let req = kodact_permissions::Request::new("Bash", kodact_permissions::Subject::Command(probe), false);
        if matches!(self.shared.permissions.read().unwrap().decide(&req), kodact_permissions::Decision::Deny { .. }) {
            return None;
        }
        // One reminder per set of changes: after one, another comes only once something changed
        // since. Without this, a re-check the loop doesn't recognize brought the same reminder
        // back: 6 of the 8 trials reminded in 090446d got it twice for files that hadn't changed.
        if let Some((at, fingerprint)) = self.verify.reminded_at {
            let shell_changed = self.verify.shell_may_have_changed
                && fingerprint.is_some()
                && self.worktree_fingerprint().await != fingerprint;
            if writes == at && !shell_changed {
                return None;
            }
        }
        let reminder = match self.verification_state().await? {
            crate::verify::Verified::Unchecked { files, shell } => crate::verify::Reminder::Unchecked { files, shell },
            // The passing-version note already said the files fail this check, and what to do.
            crate::verify::Verified::Failed { .. } if self.passing_told => return None,
            crate::verify::Verified::Failed { command } if writes > 0 => {
                crate::verify::Reminder::LastCheckFailed { command }
            }
            // `Ran` adds no reminder of its own: only the result says the check's outcome is unknown.
            crate::verify::Verified::Passed { .. } | crate::verify::Verified::Ran { .. } if writes > 0 => {
                match self.verify.built.clone() {
                    Some((command, artifact)) => crate::verify::Reminder::BuiltNotRun { command, artifact },
                    None => return None,
                }
            }
            _ => return None,
        };
        self.verify.reminders += 1;
        self.verify.reminded_at = Some((writes, self.worktree_fingerprint().await));
        self.system_event("verification", reminder.record());
        self.notice(NoticeLevel::Info, "Changes not verified yet: asking the model to run the project's checks.");
        Some(reminder.text(&vc.commands))
    }

    fn finish(
        &mut self,
        started: Instant,
        mut turn: TurnAcc,
        subtype: ResultSubtype,
        result: Option<String>,
        stop_reason: Option<String>,
        prompt_blocked: Option<String>,
    ) -> TurnResult {
        // A turn cut short keeps the reports its agents finished: the work they did is returned,
        // not lost with the answer the model never wrote.
        let result = if stop_reason.as_deref() == Some("interrupted") && !turn.reports.is_empty() {
            let mut out = result.unwrap_or_default().trim().to_string();
            let cause =
                if self.time_up.load(std::sync::atomic::Ordering::SeqCst) { "the time limit" } else { "the interrupt" };
            if !out.is_empty() {
                out.push_str("\n\n");
            }
            out.push_str(&format!("Reports the agents finished before {cause}:"));
            for (what, text) in std::mem::take(&mut turn.reports) {
                out.push_str(&format!("\n\n## {what}\n\n{}", text.trim()));
            }
            Some(out)
        } else {
            result
        };
        // A turn cut by `--max-time` ends as the limit: an error a script can tell from success.
        let (subtype, stop_reason) = if stop_reason.as_deref() == Some("interrupted")
            && self.time_up.load(std::sync::atomic::Ordering::SeqCst)
        {
            let text = "Reached the time limit (--max-time): the run stopped; the work done so far is left as it is.";
            self.notice(NoticeLevel::Error, text.to_string());
            turn.errors.push(text.to_string());
            (ResultSubtype::ErrorDuringExecution, Some("max_time".to_string()))
        } else {
            (subtype, stop_reason)
        };
        // A run cut short (a limit, an error) with a passing version saved and failing files:
        // the result says where that version is. It is reported, never put back silently.
        if subtype != ResultSubtype::Success {
            if let Some(note) = self.passing_note() {
                self.notice(NoticeLevel::Warning, note.clone());
                turn.errors.push(note);
            }
        }
        let structured_output = if self.cfg.json_schema.is_some() && subtype == ResultSubtype::Success {
            result.as_deref().and_then(crate::schema_check::reply_json)
        } else {
            None
        };
        let is_error = subtype != ResultSubtype::Success;
        let finish = self.pending_finish.take().filter(|_| subtype == ResultSubtype::Success);
        if let Some(claim) = &finish {
            self.system_event("finish", claim.clone());
        }
        self.publish();
        TurnResult {
            subtype,
            is_error,
            result,
            stop_reason,
            num_turns: turn.api_calls,
            duration_ms: started.elapsed().as_millis() as u64,
            duration_api_ms: turn.api_ms,
            usage: turn.usage,
            total_cost_usd: self.state.total_cost_usd,
            model_usage: self.state.model_usage.clone(),
            change_denied: turn.changes_ran == 0
                && turn
                    .denials
                    .iter()
                    .any(|d| self.shared.tools.get(&d.tool_name).is_none_or(|t| !t.is_read_only(&d.tool_input))),
            permission_denials: turn.denials,
            errors: turn.errors,
            structured_output,
            prompt_blocked,
            fatal: false,
            auth_failed: false,
            tool_calls: turn.tool_calls,
            verification: None,
            finish,
            missing: vec![],
            missing_described: vec![],
            over_limit: vec![],
        }
    }

    /// End the session: SessionEnd hooks, background shells. An install still running is asked to
    /// stop with SIGINT and given a moment to finish the step it is on, and the person is told
    /// what was cut short and what may be left (the model can't be any more).
    pub async fn end_session(&self, reason: &str) {
        let c = CancellationToken::new();
        let _ = tokio::time::timeout(
            Duration::from_secs(70),
            self.shared.hooks.run(HookEvent::SessionEnd, None, self.mode_str(), json!({"reason": reason}), &c),
        )
        .await;
        for note in self.shared.tool_ctx.shells.end_session().await {
            self.notice(NoticeLevel::Warning, note);
        }
    }
}

/// The reasoning a reply's content holds, in order.
fn reasoning_of(content: &[ContentBlock]) -> String {
    content
        .iter()
        .filter_map(|b| match b {
            ContentBlock::Thinking { thinking, .. } => Some(thinking.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// How much of an attempt's reasoning the finish check's second attempt is handed, in characters.
const REASK_NOTES_CHARS: usize = 4_000;

/// The end of a message's reasoning (the last [`REASK_NOTES_CHARS`] characters; `None` when it
/// had none), and its output tokens: the endpoint's count when it sent one, else the length of
/// what streamed in tokens.
fn reasoning_tail_and_tokens(m: &kodact_types::ApiMessage) -> (Option<String>, u64) {
    let thought = reasoning_of(&m.content);
    let tokens = timed_out_usage(m).output_tokens;
    let chars = thought.chars().count();
    let tail = (!thought.trim().is_empty())
        .then(|| thought.chars().skip(chars.saturating_sub(REASK_NOTES_CHARS)).collect::<String>());
    (tail, tokens)
}

/// The usage of a reply cut off before its end: the output is what the endpoint counted or an
/// estimate from what streamed (reasoning and text), whichever is more, since most endpoints send
/// the count only at the end. A check that timed out is not counted as free.
pub fn timed_out_usage(m: &kodact_types::ApiMessage) -> Usage {
    let mut usage = m.usage.clone();
    let written: usize = m.content.iter().filter_map(|b| b.as_text()).map(str::len).sum();
    let estimate = ((reasoning_of(&m.content).len() + written) / kodact_compact::BYTES_PER_TOKEN) as u64;
    usage.output_tokens = usage.output_tokens.max(estimate);
    usage
}

/// Two names for one model: equal, or the same once aliases resolve, or one
/// a dated id of the other ("claude-x" and "claude-x-20250101").
fn same_model(a: &str, b: &str) -> bool {
    let (a, b) = (kodact_api::resolve_model(a), kodact_api::resolve_model(b));
    a == b || a.starts_with(&b) || b.starts_with(&a)
}
