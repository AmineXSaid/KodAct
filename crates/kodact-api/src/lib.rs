//! Model providers.
//!
//! Every backend implements [`Provider`]: given a [`MessagesRequest`] it
//! yields the Messages API stream-event sequence (`message_start`, block
//! start/delta/stop, `message_delta`, `message_stop`). Other backends
//! translate into that sequence, so the agent loop sees one protocol.

pub mod accumulate;
pub mod auth;
pub mod effort_levels;
pub mod gemini;
pub mod gemini_rules;
pub mod learned;
pub mod limit;
pub mod messages;
pub mod mock;
pub mod models;
pub mod numbers;
pub mod openai;
pub mod pdf_text;
pub mod repair;
pub mod request_params;
pub mod route;
pub mod sse;
#[cfg(test)]
mod wire_tests;

use std::pin::Pin;
use std::time::Duration;

use futures::Stream;
use kodact_types::{MessagesRequest, StreamEvent};
use tokio_util::sync::CancellationToken;

pub use accumulate::{MessageAccumulator, INVALID_INPUT, MAX_RAW_INPUT, RAW_INPUT, TRUNCATED_INPUT};
pub use gemini::{GeminiConfig, GeminiProvider};
pub use messages::{describe_network_error, MessagesConfig, MessagesProvider};
pub use mock::{MockProvider, MockTurn};
pub use models::{resolve_model, ModelInfo, ThinkingStyle};
pub use openai::{OpenAiConfig, OpenAiProvider};
pub use repair::repair_json;

pub type EventStream = Pin<Box<dyn Stream<Item = Result<StreamEvent, ApiError>> + Send>>;

#[derive(Debug, thiserror::Error)]
pub enum ApiError {
    #[error("HTTP {status} ({kind}){}: {message}", from_url(url))]
    Http {
        status: u16,
        kind: String,
        message: String,
        retry_after: Option<Duration>,
        /// The URL that answered (no credentials or query), or empty.
        url: String,
        /// Which endpoint and key the request used, for the hint.
        origin: Option<Box<auth::Origin>>,
    },
    #[error("network error: {message}")]
    Network { message: String, origin: Option<Box<auth::Origin>> },
    #[error("stream error ({kind}): {message}")]
    Stream { kind: String, message: String },
    #[error("could not parse API response: {0}")]
    Parse(String),
    #[error("request cancelled")]
    Cancelled,
    #[error("no credentials: set KODACT_API_KEY or KODACT_AUTH_TOKEN")]
    MissingCredentials,
}

fn from_url(url: &str) -> String {
    if url.is_empty() {
        String::new()
    } else {
        format!(" from {url}")
    }
}

impl ApiError {
    /// A transport failure.
    pub fn network(message: impl Into<String>) -> Self {
        ApiError::Network { message: message.into(), origin: None }
    }

    /// Attach the endpoint a request went to, so the hint names the right variable.
    pub fn with_origin(mut self, o: auth::Origin) -> Self {
        match &mut self {
            ApiError::Http { origin, .. } | ApiError::Network { origin, .. } => *origin = Some(Box::new(o)),
            _ => {}
        }
        self
    }

    /// The endpoint refused the credentials (or none were set): the user must fix a key.
    pub fn is_auth_failure(&self) -> bool {
        if self.is_outage() {
            return false;
        }
        // Spent credit is a billing matter, not a key to sign in with again.
        if self.is_quota() {
            return false;
        }
        match self {
            ApiError::MissingCredentials => true,
            ApiError::Http { status, kind, .. } => {
                matches!(status, 401 | 403) || matches!(kind.as_str(), "authentication_error" | "permission_error")
            }
            _ => false,
        }
    }

    /// The endpoint is down for a while and says so (scheduled maintenance, an outage
    /// page): a 403 or 503 whose message says it is temporarily unavailable. Waiting can fix it.
    pub fn is_outage(&self) -> bool {
        match self {
            ApiError::Http { status: 403 | 503, message, .. } => {
                let m = message.to_ascii_lowercase();
                m.contains("maintenance") || m.contains("temporarily unavailable")
            }
            _ => false,
        }
    }

    /// The endpoint says the model doesn't exist. Fatal on a first call (a wrong name);
    /// in the middle of a run where the model has answered, the endpoint lost it for a moment.
    pub fn is_model_missing(&self) -> bool {
        match self {
            ApiError::Http { status: 400 | 404, kind, message, .. } => {
                kind == "model_not_found" || message.to_ascii_lowercase().contains("model not found")
            }
            _ => false,
        }
    }

    /// A limit that a short wait doesn't lift: spent credit, a spending cap, a billing problem.
    /// Told from a throttle by what the endpoint says, in the words the providers and gateways
    /// use; a 429 that says none of this is a throttle and is waited out.
    pub fn is_quota(&self) -> bool {
        const PHRASES: &[&str] = &[
            "insufficient_quota",
            "credit balance",
            "insufficient credit",
            "insufficient balance",
            "insufficient funds",
            "out of credits",
            "billing hard limit",
            "spend limit",
            "spending limit",
            "payment required",
        ];
        match self {
            ApiError::Http { status: 402, .. } => true,
            ApiError::Http { status: 403 | 429, kind, message, .. } => {
                let m = message.to_ascii_lowercase();
                matches!(kind.as_str(), "billing_error" | "insufficient_quota") || PHRASES.iter().any(|p| m.contains(p))
            }
            _ => false,
        }
    }

    /// The wait the endpoint asks for, when it is longer than a retry sleeps ([`MAX_RETRY_WAIT`]).
    /// Trying again sooner fails the same way, so the caller decides: wait it in full, or stop
    /// and say how long.
    pub fn long_wait(&self) -> Option<Duration> {
        match self {
            ApiError::Http { retry_after: Some(d), .. } if *d > MAX_RETRY_WAIT => Some(*d),
            _ => None,
        }
    }

    /// Whether a provider may sleep and send the same request again on its own: retryable, and
    /// not asked to wait longer than a retry sleeps.
    pub fn retries_quickly(&self) -> bool {
        self.is_retryable() && self.long_wait().is_none()
    }

    /// Whether retrying the same request may succeed.
    pub fn is_retryable(&self) -> bool {
        if self.is_quota() {
            return false;
        }
        match self {
            ApiError::Http { status, .. } => matches!(status, 408 | 409 | 429 | 500..=599),
            ApiError::Network { .. } => true,
            ApiError::Stream { kind, .. } => kind == "overloaded_error" || kind == "api_error",
            _ => false,
        }
    }

    /// An error retrying won't fix: credentials, billing, a missing model.
    pub fn is_unrecoverable(&self) -> bool {
        if self.is_outage() {
            return false;
        }
        if self.is_quota() {
            return true;
        }
        match self {
            ApiError::MissingCredentials => true,
            ApiError::Http { status, kind, message, .. } => {
                matches!(status, 401..=404)
                    || matches!(kind.as_str(), "authentication_error" | "permission_error" | "billing_error")
                    || message.to_ascii_lowercase().contains("credit balance")
            }
            _ => false,
        }
    }

    /// Overloaded (529) - the trigger for `--fallback-model`.
    pub fn is_overloaded(&self) -> bool {
        match self {
            ApiError::Http { status, kind, .. } => *status == 529 || kind == "overloaded_error",
            ApiError::Stream { kind, .. } => kind == "overloaded_error",
            _ => false,
        }
    }

    /// The next useful action for a person reading this error.
    pub fn hint(&self) -> Option<String> {
        let origin = match self {
            ApiError::Http { origin, .. } | ApiError::Network { origin, .. } => origin.as_deref().copied(),
            _ => None,
        };
        Some(match self {
            e if e.is_quota() => {
                "The account's credit or spending limit is used up: waiting a moment won't lift it. Check the \
                 plan and billing of the endpoint, or switch model or endpoint."
                    .into()
            }
            ApiError::Http { kind, .. } if kind == "redirect" => {
                let set = origin.map_or("the base URL", |o| o.url_var());
                format!("If that is the endpoint you mean, set {set} to its address.")
            }
            // Gemini refuses a bad key with a 400 (API_KEY_INVALID), named by its kind.
            e @ ApiError::Http { .. } if e.is_auth_failure() => match origin {
                Some(o) => o.auth_hint(),
                None => "Check the endpoint's key; `kodact doctor` shows what is configured.".into(),
            },
            ApiError::Http { status: 404, .. } => match origin {
                Some(o) => o.not_found_hint(),
                None => "Check the model name (--model or KODACT_MODEL) and the endpoint URL.".into(),
            },
            e if e.long_wait().is_some() => format!(
                "The endpoint asks to wait {} before the next request: try again then, or switch model or endpoint.",
                human_wait(e.long_wait().unwrap_or_default())
            ),
            ApiError::Http { status: 413, .. } => {
                "The request is too large: run /compact or start a new session.".into()
            }
            ApiError::Http { status: 429, .. } => {
                "Rate limited: wait a moment and retry, or lower maxConcurrentRequests.".into()
            }
            e if e.is_overloaded() => "The API is overloaded: retry later, or pass --fallback-model.".into(),
            e if e.is_prompt_too_long() => "The conversation is too long: run /compact or start a new session.".into(),
            ApiError::Http { status: 500..=599, .. } => "The API failed on its side: retry in a moment.".into(),
            ApiError::Network { .. } => match origin {
                Some(o) => o.network_hint(),
                None => "Check the endpoint URL, your network connection and proxy settings.".into(),
            },
            ApiError::MissingCredentials => "Run `kodact doctor` to see what is configured.".into(),
            _ => return None,
        })
    }

    /// One line for people: what failed, the cause, and what to do next.
    pub fn describe(&self) -> String {
        match self.hint() {
            Some(h) => format!("{} {h}", self.sentence()),
            None => self.to_string(),
        }
    }

    /// The error as a sentence: ended with a period, unless the server's own words already end
    /// one ("The model `x` does not exist." stays as it is, not "exist..").
    pub fn sentence(&self) -> String {
        let s = self.to_string();
        let s = s.trim_end();
        if s.ends_with(['.', '!', '?']) {
            s.to_string()
        } else {
            format!("{s}.")
        }
    }

    /// The prompt does not fit the context window, in the words different
    /// servers use (Messages API, OpenAI, vLLM, llama.cpp, LiteLLM, gateways).
    pub fn is_prompt_too_long(&self) -> bool {
        const PHRASES: &[&str] = &[
            "prompt is too long",
            "context window",
            "too many tokens",
            "maximum context length",
            "context length",
            "context_length_exceeded",
            "exceeds the context",
            "exceed context",
            "input is too long",
            "reduce the length",
            "too large for the model",
            "available context size", // llama.cpp
            // vLLM: "max_tokens=32000 cannot be greater than max_model_len=8192", and "the
            // decoder prompt (length 600000) is longer than the maximum model length of 524288".
            "max_model_len",
            "maximum model length",
        ];
        match self {
            ApiError::Http { status: 400 | 413 | 422, kind, message, .. } => {
                let m = message.to_ascii_lowercase();
                kind == "context_length_exceeded" || PHRASES.iter().any(|p| m.contains(p)) || leaves_no_room(&m)
            }
            ApiError::Stream { message, .. } => {
                let m = message.to_ascii_lowercase();
                PHRASES.iter().any(|p| m.contains(p)) || leaves_no_room(&m)
            }
            _ => false,
        }
    }

    /// The prompt fills the window and leaves no room for any reply: the server cut the reply it
    /// was asked for down to what the window had left, and that was nothing. vLLM, behind LiteLLM:
    /// "max_tokens must be at least 1, got 0". The request asked for more than that; only a
    /// shorter conversation helps, not a smaller reply budget.
    pub fn leaves_no_room(&self) -> bool {
        match self {
            ApiError::Http { status: 400 | 422, message, .. } | ApiError::Stream { message, .. } => {
                leaves_no_room(&message.to_ascii_lowercase())
            }
            _ => false,
        }
    }

    /// What a refusal for length says about the model: its context window and the size of the
    /// prompt it refused, when the server states them. vLLM and OpenAI: "maximum context length
    /// is 100000 tokens ... your prompt contains at least 68001 input tokens" (or "your messages
    /// resulted in N tokens"); llama.cpp: "request (N tokens) exceeds the available context size
    /// (M tokens)"; the Messages API: "prompt is too long: N tokens > M maximum". Gateways such as
    /// LiteLLM pass these words on. Any size is read; nothing is assumed about the server.
    pub fn reported_limits(&self) -> ReportedLimits {
        if !self.is_prompt_too_long() {
            return ReportedLimits::default();
        }
        let m = match self {
            ApiError::Http { message, .. } | ApiError::Stream { message, .. } => message.to_ascii_lowercase(),
            _ => return ReportedLimits::default(),
        };
        let pick = |pats: &[(&str, &str)]| pats.iter().find_map(|(before, after)| number_between(&m, before, after));
        let window = pick(&[
            ("maximum context length is ", "token"),
            ("maximum context length of ", "token"),
            ("available context size (", "token"),
            ("context window of ", "token"),
            (" tokens > ", "maximum"),
            ("max_model_len=", ""),
            ("maximum model length of ", ""),
            ("maximum context length (", ")"), // vLLM: "Input length (72614) exceeds model's maximum context length (65536)."
        ])
        .filter(|w| (1_000..=1_000_000_000).contains(w));
        let prompt = pick(&[
            ("prompt contains at least ", "input token"),
            ("your messages resulted in ", "token"),
            ("request (", "token"),
            ("prompt is too long: ", "token"),
            ("decoder prompt (length ", ")"),
            ("input length (", ")"),
        ]);
        ReportedLimits { window, prompt }
    }
}

impl ApiError {
    /// The most output tokens a request may ask for, when a refusal of one that asked for more
    /// states it: OpenAI's "this model supports at most N completion tokens", the Messages API's
    /// "max_tokens: M > N, which is the maximum allowed number of output tokens", DeepSeek's "the
    /// valid range of max_tokens is [1, N]", Groq's "`max_tokens` must be less than or equal to
    /// `N`". Gateways such as LiteLLM pass these words on. `None` for anything else, a refusal
    /// that states the window (vLLM's "cannot be greater than max_model_len") included.
    pub fn reported_max_output(&self) -> Option<u32> {
        let m = match self {
            ApiError::Http { status: 400 | 413 | 422, message, .. } | ApiError::Stream { message, .. } => {
                message.to_ascii_lowercase()
            }
            _ => return None,
        };
        // Only a refusal about the reply's length.
        let about_reply = [
            "max_tokens",
            "max tokens",
            "max_completion_tokens",
            "max_new_tokens",
            "output tokens",
            "completion tokens",
        ];
        if !about_reply.iter().any(|k| m.contains(k)) {
            return None;
        }
        [
            ("supports at most ", "completion token"),
            ("supports at most ", "output token"),
            // The number reader takes the comma after it for a thousands separator.
            (" > ", "which is the maximum allowed number of output tokens"),
            ("valid range of max_tokens is [1, ", "]"),
            ("must be less than or equal to `", "`"),
            ("must be less than or equal to ", ""),
            // NVIDIA's API: "Validation: Max tokens must not exceed 1048576, got 100000000".
            ("must not exceed ", ""),
        ]
        .iter()
        .find_map(|(before, after)| number_between(&m, before, after))
        .filter(|n| (64..=100_000_000).contains(n))
        .and_then(|n| u32::try_from(n).ok())
    }
}

/// See [`ApiError::reported_limits`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ReportedLimits {
    pub window: Option<u64>,
    pub prompt: Option<u64>,
}

/// `m` (lower-cased) is a refusal for a reply budget of nothing: "max_tokens must be at least 1,
/// got 0" and its variants ("max_completion_tokens", "value=0").
fn leaves_no_room(m: &str) -> bool {
    let named = m.contains("max_tokens") || m.contains("max_completion_tokens");
    named && m.contains("must be at least 1") && (m.contains("got 0") || m.contains("value=0"))
}

/// The whole number right after `before` in `m`, when `after` follows it (spaces, commas and
/// underscores inside the number are skipped).
fn number_between(m: &str, before: &str, after: &str) -> Option<u64> {
    let mut rest = m;
    while let Some(i) = rest.find(before) {
        let tail = &rest[i + before.len()..];
        let len = tail.find(|c: char| !(c.is_ascii_digit() || c == ',' || c == '_')).unwrap_or(tail.len());
        let digits: String = tail[..len].chars().filter(char::is_ascii_digit).collect();
        if !digits.is_empty() && tail[len..].trim_start().starts_with(after) {
            return digits.parse().ok();
        }
        rest = tail;
    }
    None
}

/// A source of model turns.
/// Run one request to completion and return the whole message (for side
/// requests such as summaries; the agent loop streams instead).
pub async fn complete(
    provider: &dyn Provider,
    request: MessagesRequest,
    cancel: &CancellationToken,
) -> Result<kodact_types::ApiMessage, ApiError> {
    use futures::StreamExt;
    let mut stream = provider.stream(request, cancel.clone()).await?;
    let mut acc = MessageAccumulator::new();
    loop {
        let next = tokio::select! {
            n = stream.next() => n,
            _ = cancel.cancelled() => return Err(ApiError::Cancelled),
        };
        match next {
            Some(Ok(ev)) => acc.push(&ev)?,
            Some(Err(e)) => return Err(e),
            None => break,
        }
    }
    acc.finish()
}

/// How [`complete_timed`] ended.
#[derive(Debug)]
pub enum Timed {
    /// The reply finished inside the time box.
    Done(kodact_types::ApiMessage),
    /// The box ran out first: what had streamed by then (`None` when nothing had), so the caller
    /// can keep the tail of the reasoning.
    TimedOut(Option<kodact_types::ApiMessage>),
}

/// [`complete`] under time limits that count only what the model does, as the agent loop's
/// time-box does: `first_wait` for the first piece of content to arrive (a long prompt can take
/// minutes to be read before anything streams), then `think_box` from that piece for the model to
/// start its answer. Once an answer's text has started, only `hard` still applies: a limit on the
/// whole call, from its start, that cuts even text, so an endpoint that streams its reasoning as
/// plain text is bounded too. A limit that runs out drops the stream and cancels a child of
/// `cancel` only: the caller's own token, the turn's, is never cancelled by a timeout. The message
/// so far comes back with it.
pub async fn complete_timed(
    provider: &dyn Provider,
    request: MessagesRequest,
    cancel: &CancellationToken,
    first_wait: Duration,
    think_box: Duration,
    hard: Duration,
) -> Result<Timed, ApiError> {
    use futures::StreamExt;
    use kodact_types::{ContentBlock, Delta};
    // Until the first content arrives: `first_wait`; then `think_box`; then only `hard`, which
    // bounds every phase.
    let hard = tokio::time::Instant::now() + hard;
    let mut deadline = Some((tokio::time::Instant::now() + first_wait).min(hard));
    let (mut waiting, mut answering) = (true, false);
    let child = cancel.child_token();
    let timeout = |d: Option<tokio::time::Instant>| async move {
        match d {
            Some(d) => tokio::time::sleep_until(d).await,
            None => std::future::pending().await,
        }
    };
    let started = tokio::select! {
        s = provider.stream(request, child.clone()) => s,
        _ = timeout(deadline) => {
            child.cancel();
            return Ok(Timed::TimedOut(None));
        }
        _ = cancel.cancelled() => return Err(ApiError::Cancelled),
    };
    let mut stream = started?;
    let mut acc = MessageAccumulator::new();
    loop {
        let next = tokio::select! {
            n = stream.next() => n,
            _ = timeout(deadline) => {
                child.cancel();
                return Ok(Timed::TimedOut(acc.snapshot().cloned()));
            }
            _ = cancel.cancelled() => return Err(ApiError::Cancelled),
        };
        match next {
            Some(Ok(ev)) => {
                if waiting
                    && matches!(ev, StreamEvent::ContentBlockStart { .. } | StreamEvent::ContentBlockDelta { .. })
                {
                    waiting = false;
                    deadline = Some((tokio::time::Instant::now() + think_box).min(hard));
                }
                let text_starts = match &ev {
                    StreamEvent::ContentBlockStart { content_block, .. } => {
                        matches!(content_block, ContentBlock::Text { .. })
                    }
                    StreamEvent::ContentBlockDelta { delta: Delta::TextDelta { text }, .. } => !text.is_empty(),
                    _ => false,
                };
                if text_starts && !answering {
                    answering = true;
                    deadline = Some(hard);
                }
                acc.push(&ev)?
            }
            Some(Err(e)) => return Err(e),
            None => break,
        }
    }
    acc.finish().map(Timed::Done)
}

#[async_trait::async_trait]
pub trait Provider: Send + Sync {
    /// Short identifier (`messages`, `openai`, `mock`).
    fn name(&self) -> &str;

    /// Start a streaming request. Implementations retry transient failures
    /// that happen before the first event; once events flow, errors surface
    /// in the stream.
    async fn stream(&self, request: MessagesRequest, cancel: CancellationToken) -> Result<EventStream, ApiError>;

    /// Count input tokens for a request, if the backend supports it.
    async fn count_tokens(&self, _request: &MessagesRequest) -> Option<u64> {
        None
    }

    /// Does a request send the model's earlier reasoning back to it on its own? Then a reply's
    /// reasoning takes room in the next request. The Messages API and Gemini send it back; chat
    /// completions don't (except to Gemini), so there the reasoning is gone after its reply,
    /// unless the request carries it ([`MessagesRequest::carry_reasoning`], `carryReasoning`).
    fn resends_reasoning(&self, _model: &str) -> bool {
        true
    }

    /// The models this endpoint offers, for `/model`. `None`: it doesn't
    /// list them (any model id can still be set by hand).
    /// `kodact doctor --probe`: one authenticated request that changes nothing
    /// (the model list); `Some(Ok(n))` with the number of models listed.
    async fn probe(&self) -> Option<Result<usize, ApiError>> {
        self.list_models().await.map(|r| r.map(|m| m.len()))
    }

    /// The endpoint and where its key came from (`None` for test providers).
    fn origin(&self) -> Option<auth::Origin> {
        None
    }

    /// The base URL requests go to, when it isn't the provider's default.
    fn base_url(&self) -> Option<String> {
        None
    }

    async fn list_models(&self) -> Option<Result<Vec<String>, ApiError>> {
        None
    }

    /// The endpoint that serves `model`, when this provider is made of several
    /// ([`route::RoutedProvider`]); `None` when it is one endpoint itself.
    fn serving(&self, _model: &str) -> Option<std::sync::Arc<dyn Provider>> {
        None
    }

    /// The name of the endpoint `model` goes to, and the id it is sent there as, when this
    /// provider is made of several endpoints (`endpoints` in the settings); `None` otherwise.
    fn endpoint_for(&self, _model: &str) -> Option<(String, String)> {
        None
    }
}

/// The model id `name` runs as in this session. An id is itself. A shorthand for a Claude model
/// (`sonnet`, `opus`, `haiku`, as agents and skills written for the reference CLI name them)
/// is that Claude id where an endpoint serves it: `listed` (the endpoints' model lists) has it,
/// or the endpoint it would go to speaks the Messages API. Elsewhere it is `Err` with why, and
/// the caller keeps the model it had: a gateway serving other models would refuse the id.
pub fn usable_model(p: &std::sync::Arc<dyn Provider>, name: &str, listed: &[String]) -> Result<String, String> {
    let id = resolve_model(name);
    if !models::is_alias(name) || listed.contains(&id) || serving(p, &id).name() == "messages" {
        return Ok(id);
    }
    Err(format!("`{}` names a Claude model none of your endpoints serves", name.trim()))
}

/// How long [`probe_limits`] waits for the endpoint's answer.
pub const PROBE_WAIT: Duration = Duration::from_secs(8);

/// Learn `model`'s context window (and reply limit) from its endpoint, without using the model:
/// one request asking for an impossible reply (100,000,000 tokens), which vLLM, LiteLLM and
/// OpenAI-compatible servers refuse before generating anything, stating the limit ("cannot be
/// greater than max_model_len=65536", "maximum context length (65536)", "supports at most 16384
/// completion tokens"). What it states is kept as the endpoint's own word, for this session and
/// the next ([`models::reported_window`]). An endpoint that takes the request instead is stopped
/// at once. Returns the window learned.
pub async fn probe_limits(p: &std::sync::Arc<dyn Provider>, model: &str) -> Option<u64> {
    let mut request: MessagesRequest =
        serde_json::from_value(serde_json::json!({"model": model, "max_tokens": 100_000_000u32, "messages": []}))
            .ok()?;
    request.messages.push(kodact_types::Message::user_text("hi"));
    let cancel = CancellationToken::new();
    let answer = tokio::time::timeout(PROBE_WAIT, p.stream(request, cancel.clone())).await;
    cancel.cancel();
    let e = match answer {
        Ok(Err(e)) => e,
        // Taken (and stopped), or no answer in time: nothing stated.
        _ => return None,
    };
    if let Some(n) = e.reported_max_output() {
        models::reported_max_output(model, n);
    }
    let window = e.reported_limits().window?;
    models::reported_window(model, window);
    Some(window)
}

/// The provider whose endpoint serves `model`: `p` itself, or the endpoint a routed provider
/// sends it to. Its name, origin and URL are that endpoint's.
pub fn serving(p: &std::sync::Arc<dyn Provider>, model: &str) -> std::sync::Arc<dyn Provider> {
    p.serving(model).unwrap_or_else(|| p.clone())
}

/// The longest a retry sleeps before sending the same request again. A `retry-after` beyond it
/// is not shortened to it (the request would be refused again): see [`ApiError::long_wait`].
pub const MAX_RETRY_WAIT: Duration = Duration::from_secs(60);

/// A wait in words: "45s", "12m", "2h 05m".
pub fn human_wait(d: Duration) -> String {
    let s = d.as_secs();
    match s {
        0..=89 => format!("{}s", s.max(1)),
        90..=5_399 => format!("{}m", s.div_ceil(60)),
        _ => format!("{}h {:02}m", s / 3600, (s % 3600).div_ceil(60).min(59)),
    }
}

/// Exponential backoff with an upper bound; honours `retry-after` when given.
pub fn backoff_delay(attempt: u32, retry_after: Option<Duration>) -> Duration {
    if let Some(d) = retry_after {
        return d.min(MAX_RETRY_WAIT);
    }
    let base = 500u64.saturating_mul(1u64 << attempt.min(6));
    Duration::from_millis(base.min(32_000))
}

#[cfg(test)]
mod outage_tests {
    use super::{ApiError, ReportedLimits};

    fn http(status: u16, message: &str) -> ApiError {
        ApiError::Http {
            status,
            kind: "error".into(),
            message: message.into(),
            retry_after: None,
            url: String::new(),
            origin: None,
        }
    }

    /// The window and prompt size a refusal states, in each server's words, at any size.
    #[test]
    fn a_refusal_for_length_gives_the_window_and_the_prompt() {
        // The run of 2026-11-10 (path-tracing): LiteLLM passing on vLLM's refusal, escaped.
        let litellm = r#"{"detail":"litellm.ContextWindowExceededError: litellm.BadRequestError: ContextWindowExceededError: Hosted_vllmException - {\"error\":{\"message\":\"This model's maximum context length is 100000 tokens. However, you requested 32000 output tokens and your prompt contains at least 68001 input tokens, for a total of at least 100001 tokens. Please reduce the length of the input prompt or the number of requested output tokens. (parameter=input_tokens, value=68001)\"}}"}"#;
        assert_eq!(
            http(400, litellm).reported_limits(),
            ReportedLimits { window: Some(100_000), prompt: Some(68_001) }
        );
        let openai = "This model's maximum context length is 128000 tokens. However, your messages resulted in 130512 tokens. Please reduce the length of the messages.";
        assert_eq!(
            http(400, openai).reported_limits(),
            ReportedLimits { window: Some(128_000), prompt: Some(130_512) }
        );
        let llama = "the request exceeds the available context size, try increasing it: request (8193 tokens) exceeds the available context size (8192 tokens)";
        assert_eq!(http(400, llama).reported_limits(), ReportedLimits { window: Some(8_192), prompt: Some(8_193) });
        let messages = "prompt is too long: 1000001 tokens > 1000000 maximum";
        assert_eq!(
            http(400, messages).reported_limits(),
            ReportedLimits { window: Some(1_000_000), prompt: Some(1_000_001) }
        );
        // vLLM's other words: a reply asked for that is larger than the whole window (as DeepSeek V4
        // Flash answered on 2026-11-11), and a prompt that is.
        let reply_too_large = r#"{"detail":"litellm.BadRequestError: Hosted_vllmException - {\"error\":{\"message\":\"max_tokens=100000000 cannot be greater than max_model_len=524288. Please request fewer output tokens. (parameter=max_tokens, value=100000000)\"}}. Received Model Group=deepseek-v4-flash"}"#;
        assert_eq!(
            http(400, reply_too_large).reported_limits(),
            ReportedLimits { window: Some(524_288), prompt: None }
        );
        let prompt_too_large = "The decoder prompt (length 600000) is longer than the maximum model length of 524288. Make sure that `max_model_len` is no smaller than the number of text tokens.";
        assert_eq!(
            http(400, prompt_too_large).reported_limits(),
            ReportedLimits { window: Some(524_288), prompt: Some(600_000) }
        );
        // vLLM's newer words for the same refusal (seen behind LiteLLM at a 65,536-token window).
        let input_length = r#"litellm.BadRequestError: Hosted_vllmException - {"error":{"message":"Input length (72614) exceeds model's maximum context length (65536).","type":"BadRequestError","param":null,"code":400}}"#;
        assert!(http(400, input_length).is_prompt_too_long());
        assert_eq!(
            http(400, input_length).reported_limits(),
            ReportedLimits { window: Some(65_536), prompt: Some(72_614) }
        );
        let huge = "This model's maximum context length is 10,000,000 tokens. However, your messages resulted in 10,000,500 tokens.";
        assert_eq!(http(400, huge).reported_limits().window, Some(10_000_000));
        // A refusal that names no size, and errors of another kind, say nothing.
        assert_eq!(http(400, "input is too long for requested model").reported_limits(), ReportedLimits::default());
        assert_eq!(http(500, openai).reported_limits(), ReportedLimits::default());
        assert_eq!(
            http(400, "maximum context length is 12 tokens").reported_limits().window,
            None,
            "not a real window"
        );
    }

    /// A prompt that fills the window leaves a reply budget of nothing, and the server refuses
    /// it ("max_tokens must be at least 1, got 0"): a refusal for length, with no window or reply
    /// limit stated, that no smaller reply budget cures.
    #[test]
    fn a_refusal_for_a_reply_budget_of_nothing_is_a_refusal_for_length() {
        let vllm = r#"litellm.BadRequestError: Hosted_vllmException - {"error":{"message":"max_tokens must be at least 1, got 0. (parameter=max_tokens, value=0)","type":"BadRequestError","param":"max_tokens","code":400}}"#;
        let e = http(400, vllm);
        assert!(e.leaves_no_room() && e.is_prompt_too_long());
        assert_eq!(e.reported_limits(), ReportedLimits::default());
        assert_eq!(e.reported_max_output(), None, "it states no limit to learn");
        // Other refusals about max_tokens are not this one.
        for other in [
            "max_tokens must be less than or equal to 4096",
            "max_tokens is too large: 32000. This model supports at most 16384 completion tokens",
            "max_tokens must be at least 1, got -5",
        ] {
            assert!(!http(400, other).leaves_no_room(), "{other}");
        }
        assert!(!http(500, vllm).leaves_no_room() && !http(500, vllm).is_prompt_too_long());
    }

    /// The reply limit a refusal states, in each server's words; nothing from a refusal of the
    /// window or of anything else.
    #[test]
    fn a_refusal_of_the_reply_length_gives_the_output_limit() {
        let openai = "max_tokens is too large: 32000. This model supports at most 16384 completion tokens, whereas you provided 32000.";
        assert_eq!(http(400, openai).reported_max_output(), Some(16_384));
        let messages = "max_tokens: 64001 > 64000, which is the maximum allowed number of output tokens for claude-x";
        assert_eq!(http(400, messages).reported_max_output(), Some(64_000));
        let deepseek = "Invalid max_tokens value, the valid range of max_tokens is [1, 8192]";
        assert_eq!(http(400, deepseek).reported_max_output(), Some(8_192));
        let groq = "`max_tokens` must be less than or equal to `8192`, the maximum value for `max_tokens` is less than the `context_window` for this model";
        assert_eq!(http(400, groq).reported_max_output(), Some(8_192));
        let plain = "max_tokens must be less than or equal to 4096";
        assert_eq!(http(422, plain).reported_max_output(), Some(4_096));
        // Passed on by LiteLLM, escaped.
        let litellm = r#"{"detail":"litellm.BadRequestError: OpenAIException - {\"error\":{\"message\":\"max_tokens is too large: 32000. This model supports at most 4096 completion tokens\"}}"}"#;
        assert_eq!(http(400, litellm).reported_max_output(), Some(4_096));
        let nvidia = r#"{"message":"Validation: Max tokens must not exceed 1048576, got 100000000","type":"Bad Request","code":400}"#;
        assert_eq!(http(400, nvidia).reported_max_output(), Some(1_048_576));
        // Learned, it also lifts the guessed window: a reply that long fits in it. As large as
        // the window, it is a ceiling on the request, not a reply size: a quarter is asked for.
        assert!(crate::models::reported_max_output("nvidia/learned-reply-limit", 1_048_576));
        let info = crate::models::model_info_or_default("nvidia/learned-reply-limit");
        assert_eq!((info.context_window, info.max_output), (1_048_576, 262_144));
        // A window refusal, or anything else, gives none.
        let vllm =
            "max_tokens=100000000 cannot be greater than max_model_len=524288. Please request fewer output tokens.";
        assert_eq!(http(400, vllm).reported_max_output(), None);
        let window = "This model's maximum context length is 100000 tokens. However, you requested 32000 output tokens";
        assert_eq!(http(400, window).reported_max_output(), None);
        assert_eq!(http(400, "temperature must be less than or equal to 2").reported_max_output(), None);
        assert_eq!(http(500, openai).reported_max_output(), None);
        assert_eq!(
            http(400, "max_tokens must be less than or equal to 2").reported_max_output(),
            None,
            "not a real limit"
        );
    }

    #[test]
    fn maintenance_is_an_outage_not_a_refused_key() {
        let m = http(403, "This service is temporarily unavailable while we perform scheduled maintenance");
        assert!(m.is_outage() && !m.is_auth_failure() && !m.is_unrecoverable());
        let key = http(403, "Forbidden");
        assert!(!key.is_outage() && key.is_auth_failure() && key.is_unrecoverable());
        assert!(http(503, "Service temporarily unavailable").is_outage());
        let gone = http(400, r#"{"detail":"Model not found"}"#);
        assert!(
            gone.is_model_missing() && !gone.is_retryable(),
            "not retried unless the engine knows the model answered"
        );
        assert!(!http(400, "bad request").is_model_missing());
    }

    #[test]
    fn a_spent_quota_is_told_from_a_throttle() {
        let throttle = http(429, "Rate limit reached for requests per minute");
        assert!(throttle.is_retryable() && !throttle.is_quota() && !throttle.is_unrecoverable());
        // Gemini words a per-minute throttle this way too: not enough to call it a quota.
        assert!(http(429, "You exceeded your current quota, please retry in 12s").is_retryable());
        for spent in [
            http(429, "You exceeded your current quota. code: insufficient_quota"),
            http(429, "Your credit balance is too low to access the API"),
            http(402, "Payment Required"),
            http(403, "Insufficient balance"),
            http(429, "Monthly spend limit reached"),
        ] {
            assert!(spent.is_quota() && !spent.is_retryable() && spent.is_unrecoverable(), "{spent}");
            assert!(spent.describe().contains("credit or spending limit"), "{}", spent.describe());
        }
        let kind = ApiError::Http {
            status: 429,
            kind: "insufficient_quota".into(),
            message: "quota".into(),
            retry_after: None,
            url: String::new(),
            origin: None,
        };
        assert!(kind.is_quota());
    }

    #[test]
    fn a_long_wait_is_not_shortened_to_a_retry() {
        let after = |secs| ApiError::Http {
            status: 429,
            kind: "rate_limit_error".into(),
            message: "slow down".into(),
            retry_after: Some(std::time::Duration::from_secs(secs)),
            url: String::new(),
            origin: None,
        };
        assert!(after(30).retries_quickly() && after(30).long_wait().is_none());
        assert!(after(60).retries_quickly(), "the cap itself is still a retry");
        let long = after(48 * 60);
        assert!(long.is_retryable() && !long.retries_quickly());
        assert_eq!(long.long_wait(), Some(std::time::Duration::from_secs(2880)));
        assert!(long.describe().contains("asks to wait 48m"), "{}", long.describe());
        assert_eq!(super::human_wait(std::time::Duration::from_secs(45)), "45s");
        assert_eq!(super::human_wait(std::time::Duration::from_secs(7500)), "2h 05m");
    }
}

#[cfg(test)]
mod probe_tests {
    use super::*;
    use std::sync::Arc;

    /// An endpoint that refuses every request with `message`, and counts them.
    struct Refuses(&'static str, std::sync::atomic::AtomicUsize);

    #[async_trait::async_trait]
    impl Provider for Refuses {
        fn name(&self) -> &str {
            "openai"
        }
        async fn stream(&self, r: MessagesRequest, _: CancellationToken) -> Result<EventStream, ApiError> {
            self.1.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            assert_eq!(r.max_tokens, 100_000_000, "an impossible reply, refused before any token");
            Err(ApiError::Http {
                status: 400,
                kind: "error".into(),
                message: self.0.into(),
                retry_after: None,
                url: String::new(),
                origin: None,
            })
        }
    }

    /// A model KodAct doesn't know: one refused request teaches its window, as the endpoint
    /// states it, in the wordings vLLM uses behind LiteLLM; a refusal that states nothing
    /// leaves the guess.
    #[tokio::test]
    async fn one_refused_request_teaches_an_unknown_models_window() {
        let old: Arc<dyn Provider> = Arc::new(Refuses(
            "litellm.BadRequestError: Hosted_vllmException - max_tokens=100000000 cannot be greater than max_model_len=65536. Please request fewer output tokens.",
            Default::default(),
        ));
        assert!(models::window_unknown("probe-test-old-vllm"));
        assert_eq!(probe_limits(&old, "probe-test-old-vllm").await, Some(65_536));
        assert!(!models::window_unknown("probe-test-old-vllm"));
        assert_eq!(models::model_info_or_default("probe-test-old-vllm").context_window, 65_536);
        assert_eq!(models::limits_source("probe-test-old-vllm"), models::LimitsSource::Listed);

        let new: Arc<dyn Provider> = Arc::new(Refuses(
            "Input length (100000010) exceeds model's maximum context length (131072).",
            Default::default(),
        ));
        assert_eq!(probe_limits(&new, "probe-test-new-vllm").await, Some(131_072));

        let silent: Arc<dyn Provider> = Arc::new(Refuses("bad request", Default::default()));
        assert_eq!(probe_limits(&silent, "probe-test-silent").await, None);
        assert!(models::window_unknown("probe-test-silent"));
    }
}

#[cfg(test)]
mod timed_tests {
    use super::*;
    use crate::mock::{MockProvider, MockTurn};

    fn request() -> MessagesRequest {
        MessagesRequest {
            model: "m".into(),
            max_tokens: 100,
            messages: vec![],
            system: vec![],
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
        }
    }

    /// A provider whose stream is read slowly at the start: the call itself, or the first event.
    struct Slow {
        inner: MockProvider,
        before_stream: Duration,
        before_first: Duration,
    }

    #[async_trait::async_trait]
    impl Provider for Slow {
        fn name(&self) -> &str {
            "slow"
        }

        async fn stream(&self, r: MessagesRequest, c: CancellationToken) -> Result<EventStream, ApiError> {
            use futures::StreamExt;
            tokio::time::sleep(self.before_stream).await;
            let first = self.before_first;
            let inner = self.inner.stream(r, c).await?;
            Ok(Box::pin(inner.enumerate().then(move |(i, ev)| async move {
                if i == 0 {
                    tokio::time::sleep(first).await;
                }
                ev
            })))
        }
    }

    /// An outer limit long enough to stay out of the way of the tests that don't test it.
    const HARD: Duration = Duration::from_secs(30);

    /// A reply inside the box is the whole message; one that runs past it is dropped at the box,
    /// with what streamed, and the caller's token is not cancelled by it.
    #[tokio::test]
    async fn a_reply_past_its_box_is_cut_there_and_the_callers_token_stays() {
        let cancel = CancellationToken::new();
        let (wait, think) = (Duration::from_secs(5), Duration::from_secs(5));
        let fast = MockProvider::new([MockTurn::text("done")]);
        match complete_timed(&fast, request(), &cancel, wait, think, HARD).await.unwrap() {
            Timed::Done(m) => assert_eq!(m.content[0].as_text(), Some("done")),
            Timed::TimedOut(_) => panic!("a reply with no delay ran out of its box"),
        }
        let slow = MockProvider::new([MockTurn::text("late").with_delay(Duration::from_secs(5))]);
        let t0 = std::time::Instant::now();
        let out = complete_timed(&slow, request(), &cancel, Duration::from_millis(100), think, HARD).await.unwrap();
        assert!(matches!(out, Timed::TimedOut(_)), "{out:?}");
        assert!(t0.elapsed() < Duration::from_secs(2), "{:?}", t0.elapsed());
        assert!(!cancel.is_cancelled(), "a timeout never cancels the caller's token");
        // The caller's own cancellation still ends it as an error.
        cancel.cancel();
        let slow = MockProvider::new([MockTurn::text("late").with_delay(Duration::from_secs(5))]);
        let out = complete_timed(&slow, request(), &cancel, wait, think, HARD).await;
        assert!(matches!(out, Err(ApiError::Cancelled)), "{out:?}");
    }

    /// An answer that has started is not cut by the box: its text streams past it and still comes
    /// back whole, within the outer limit. The box is for the reasoning before it.
    #[tokio::test]
    async fn an_answer_streaming_past_the_box_is_not_cut() {
        let cancel = CancellationToken::new();
        // Six events, 60 ms apart: the text starts at the second and ends at about 360 ms,
        // past a box of 150 ms from the first content.
        let p = MockProvider::new([MockTurn::text("the verdict").with_delay(Duration::from_millis(60))]);
        let out =
            complete_timed(&p, request(), &cancel, Duration::from_secs(5), Duration::from_millis(150), HARD).await;
        match out.unwrap() {
            Timed::Done(m) => assert_eq!(m.content[0].as_text(), Some("the verdict")),
            Timed::TimedOut(_) => panic!("the answer was cut while it streamed"),
        }
        // Reasoning that doesn't end within the box is cut, with what streamed.
        let thinking = kodact_types::ContentBlock::Thinking { thinking: "hmm".into(), signature: "s".into() };
        let p =
            MockProvider::new([MockTurn::blocks(vec![thinking], kodact_types::StopReason::EndTurn)
                .with_delay(Duration::from_millis(60))]);
        let out =
            complete_timed(&p, request(), &cancel, Duration::from_secs(5), Duration::from_millis(100), HARD).await;
        assert!(matches!(out.unwrap(), Timed::TimedOut(Some(_))));
    }

    /// The box counts from the first content, not from the request: a prompt that takes long to
    /// be read (before the stream, or before its first event) doesn't spend it; the wait for the
    /// first content is bounded on its own.
    #[tokio::test]
    async fn the_box_starts_at_the_first_content_and_the_wait_for_it_is_bounded_alone() {
        let cancel = CancellationToken::new();
        let box_ = Duration::from_millis(150);
        for (before_stream, before_first) in [(400, 0), (0, 400), (200, 200)] {
            let p = Slow {
                inner: MockProvider::new([MockTurn::text("ok")]),
                before_stream: Duration::from_millis(before_stream),
                before_first: Duration::from_millis(before_first),
            };
            let out = complete_timed(&p, request(), &cancel, Duration::from_secs(3), box_, HARD).await.unwrap();
            assert!(matches!(out, Timed::Done(_)), "{before_stream} + {before_first} ms of reading: {out:?}");
        }
        // Past the wait, nothing having arrived: timed out, and not by the box.
        let p = Slow {
            inner: MockProvider::new([MockTurn::text("ok")]),
            before_stream: Duration::ZERO,
            before_first: Duration::from_secs(5),
        };
        let t0 = std::time::Instant::now();
        let out = complete_timed(&p, request(), &cancel, Duration::from_millis(300), box_, HARD).await.unwrap();
        assert!(matches!(out, Timed::TimedOut(None)), "{out:?}");
        assert!(t0.elapsed() >= Duration::from_millis(280) && t0.elapsed() < Duration::from_secs(2));
    }

    /// The outer limit cuts even text: an endpoint that streams its reasoning as plain answer text
    /// would otherwise never be bounded once it starts.
    #[tokio::test]
    async fn text_streaming_past_the_outer_limit_is_cut() {
        let cancel = CancellationToken::new();
        // Six events, 60 ms apart: the text starts at once and ends at about 360 ms.
        let p = MockProvider::new([MockTurn::text("thinking out loud").with_delay(Duration::from_millis(60))]);
        let t0 = std::time::Instant::now();
        let out = complete_timed(
            &p,
            request(),
            &cancel,
            Duration::from_secs(5),
            Duration::from_secs(5),
            Duration::from_millis(150),
        )
        .await
        .unwrap();
        assert!(matches!(out, Timed::TimedOut(Some(_))), "{out:?}");
        assert!(t0.elapsed() < Duration::from_millis(330), "{:?}", t0.elapsed());
        // The same reply inside the outer limit comes back whole.
        let p = MockProvider::new([MockTurn::text("thinking out loud").with_delay(Duration::from_millis(60))]);
        let out = complete_timed(&p, request(), &cancel, Duration::from_secs(5), Duration::from_secs(5), HARD).await;
        assert!(matches!(out.unwrap(), Timed::Done(_)));
        assert!(!cancel.is_cancelled());
    }

    /// A slow first event followed by a fast reply is not cut: the outer limit leaves the wait and
    /// the reply room when they fit in it.
    #[tokio::test]
    async fn a_slow_first_event_then_a_fast_reply_is_not_cut() {
        let cancel = CancellationToken::new();
        let p = Slow {
            inner: MockProvider::new([MockTurn::text("the verdict")]),
            before_stream: Duration::ZERO,
            before_first: Duration::from_millis(400),
        };
        let out = complete_timed(
            &p,
            request(),
            &cancel,
            Duration::from_secs(1),
            Duration::from_millis(150),
            Duration::from_millis(1500),
        )
        .await
        .unwrap();
        match out {
            Timed::Done(m) => assert_eq!(m.content[0].as_text(), Some("the verdict")),
            Timed::TimedOut(_) => panic!("a fast reply after a slow first event was cut"),
        }
    }
}
