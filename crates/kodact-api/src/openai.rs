//! OpenAI-compatible `/v1/chat/completions` endpoints (custom gateways,
//! local servers). Requests are translated from the Messages shape and the
//! streamed chunks are translated back into Messages API stream events, so the
//! engine never sees the difference.

use std::collections::HashMap;
use std::time::Duration;

use kodact_types::{
    ApiMessage, ContentBlock, Delta, MediaSource, Message, MessageDeltaBody, MessagesRequest, Role, StopReason,
    StreamEvent, ToolResultContent, Usage,
};
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use crate::gemini_rules::{self, ToolNames};
use crate::messages::{http_error, spawn_sse_pump};
use crate::{backoff_delay, ApiError, EventStream, Provider};

#[derive(Debug, Clone)]
pub struct OpenAiConfig {
    /// Base URL up to and including `/v1` (e.g. `http://localhost:11434/v1`).
    pub base_url: String,
    pub api_key: Option<String>,
    /// The header the key goes in: `None` sends `Authorization: Bearer <key>`; a name sends the
    /// key as that header's whole value (Azure OpenAI's `api-key`, a gateway's `x-api-key`).
    pub auth_header: Option<String>,
    pub extra_headers: Vec<(String, String)>,
    pub max_retries: u32,
    pub timeout: Duration,
    /// The variable or setting that chose `base_url`.
    pub url_from: Option<&'static str>,
    /// Set when `api_key` came from a helper command (its setting name).
    pub key_helper: Option<&'static str>,
}

impl OpenAiConfig {
    /// The endpoint and where its key came from, for error hints.
    pub fn origin(&self) -> crate::auth::Origin {
        use crate::auth::KeyFrom;
        let key_from = match (self.api_key.is_some(), self.key_helper) {
            (false, _) => KeyFrom::None,
            (true, Some(h)) => KeyFrom::Helper(h),
            (true, None) => KeyFrom::OpenAiKey,
        };
        crate::auth::Origin { backend: crate::auth::Backend::OpenAi, url_from: self.url_from, key_from }
    }
}

impl Default for OpenAiConfig {
    fn default() -> Self {
        OpenAiConfig {
            base_url: "http://localhost:8000/v1".into(),
            api_key: None,
            auth_header: None,
            extra_headers: vec![],
            max_retries: 2,
            timeout: Duration::from_secs(300),
            url_from: None,
            key_helper: None,
        }
    }
}

pub struct OpenAiProvider {
    config: OpenAiConfig,
    http: reqwest::Client,
    /// What this endpoint refused, per model, so later turns send what it
    /// takes first time: the keys it refused (`adapt_to_refusal`).
    refused: std::sync::Mutex<std::collections::HashMap<String, Vec<String>>>,
    /// The reasoning levels this endpoint said it takes, per model (`effort_levels`).
    efforts: std::sync::Mutex<std::collections::HashMap<String, crate::effort_levels::Accepted>>,
}

/// Apply what an endpoint refused before to a fresh body.
fn apply_refused(body: &mut Value, refused: &[String]) {
    let Some(o) = body.as_object_mut() else { return };
    // Both length names refused (a gateway that turns one into the other):
    // send no length limit at all.
    if LENGTH_KEYS.iter().all(|k| refused.iter().any(|r| r == k)) {
        for k in LENGTH_KEYS {
            o.remove(k);
        }
        return;
    }
    for key in refused {
        match key.as_str() {
            "max_tokens" | "max_completion_tokens" => {
                let other = if key == "max_tokens" { "max_completion_tokens" } else { "max_tokens" };
                if let Some(v) = o.remove(key.as_str()) {
                    o.insert(other.into(), v);
                }
            }
            k => {
                o.remove(k);
            }
        }
    }
}

const LENGTH_KEYS: [&str; 2] = ["max_tokens", "max_completion_tokens"];

/// The keys `before` had that `after` lacks: what a refusal took out.
fn dropped_keys(before: &Value, after: &Value) -> Vec<String> {
    before
        .as_object()
        .map(|o| o.keys().filter(|k| after.get(k.as_str()).is_none()).cloned().collect())
        .unwrap_or_default()
}

impl OpenAiProvider {
    /// A refusal of the reasoning level that lists what the endpoint takes: the closest level to
    /// `wanted` goes in `body`, and the levels are remembered for `model`. False when the refusal
    /// is about something else, or the level sent is already one it takes.
    fn adapt_effort(&self, model: &str, wanted: Option<&str>, body: &mut Value, e: &ApiError) -> bool {
        let (Some(wanted), ApiError::Http { status: 400 | 422, message, .. }) = (wanted, e) else { return false };
        let Some(accepted) = crate::effort_levels::from_refusal(message) else { return false };
        let Some(setting) = crate::effort_levels::pick(wanted, &accepted) else { return false };
        let before = crate::effort_levels::sent(body);
        crate::effort_levels::apply(body, setting);
        if crate::effort_levels::sent(body) == before {
            return false;
        }
        if let Ok(mut m) = self.efforts.lock() {
            m.insert(model.to_string(), accepted);
        }
        true
    }

    /// LiteLLM's per-model limits, at `<base>/model/info` or, for a base ending in `/v1`, at
    /// the gateway's root. Errors and other servers' pages are ignored: this only adds windows.
    async fn read_model_info(&self) {
        let base = self.config.base_url.trim_end_matches('/');
        let mut urls = vec![format!("{base}/model/info")];
        if let Some(root) = base.strip_suffix("/v1") {
            urls.push(format!("{root}/model/info"));
        }
        for url in urls {
            let mut rb = self.http.get(&url).timeout(Duration::from_secs(5));
            rb = self.authed(rb);
            let Ok(res) = rb.send().await else { continue };
            if !res.status().is_success() {
                continue;
            }
            if let Ok(body) = res.json::<Value>().await {
                if record_model_info(&body) {
                    return;
                }
            }
        }
    }

    /// The key, in the header the endpoint reads it from, and the custom headers.
    fn authed(&self, mut rb: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        if let Some(k) = &self.config.api_key {
            rb = match &self.config.auth_header {
                Some(name) => rb.header(name.as_str(), k),
                None => rb.bearer_auth(k),
            };
        }
        for (k, v) in &self.config.extra_headers {
            rb = rb.header(k, v);
        }
        rb
    }

    pub fn new(config: OpenAiConfig) -> Result<Self, ApiError> {
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(30))
            .redirect(crate::auth::redirects_within_host())
            .read_timeout(crate::messages::client_read_timeout(config.timeout))
            .build()
            .map_err(|e| ApiError::network(e.to_string()))?;
        Ok(OpenAiProvider { config, http, refused: Default::default(), efforts: Default::default() })
    }
}

/// Every object schema given `properties`, `{}` where it has none: LM Studio, among others,
/// refuses an object schema without it, and an MCP tool that takes no arguments often sends
/// just `{"type": "object"}`. Only schema positions are walked (properties, items, combinators,
/// definitions), never values such as `default`, `const` or `examples`.
fn with_properties(v: &mut Value) {
    let Value::Object(o) = v else { return };
    let object = match o.get("type") {
        Some(Value::String(t)) => t == "object",
        Some(Value::Array(ts)) => ts.iter().any(|t| t == "object"),
        _ => false,
    };
    if object && !o.contains_key("properties") {
        o.insert("properties".into(), json!({}));
    }
    for key in ["properties", "patternProperties", "$defs", "definitions"] {
        if let Some(Value::Object(m)) = o.get_mut(key) {
            m.values_mut().for_each(with_properties);
        }
    }
    for key in ["items", "additionalProperties", "not", "if", "then", "else", "contains"] {
        if let Some(s) = o.get_mut(key) {
            match s {
                Value::Array(a) => a.iter_mut().for_each(with_properties),
                s => with_properties(s),
            }
        }
    }
    for key in ["anyOf", "oneOf", "allOf", "prefixItems"] {
        if let Some(Value::Array(a)) = o.get_mut(key) {
            a.iter_mut().for_each(with_properties);
        }
    }
}

/// The tool names a request sends: Gemini models get an alias for each name
/// they wouldn't take (`gemini_rules`); everything else, the names as they are.
pub fn tool_names(req: &MessagesRequest) -> ToolNames {
    if gemini_rules::is_gemini(&req.model) {
        ToolNames::new(req.tools.iter().map(|t| t.name.as_str()))
    } else {
        ToolNames::default()
    }
}

/// What writing history back needs to know about the request.
struct Writing<'a> {
    /// A Gemini model (behind Google's endpoint or a gateway such as OmniRoute).
    gemini: bool,
    /// Gemini 3 or later: the first call of a turn needs a thought signature.
    gemini3: bool,
    names: &'a ToolNames,
    /// Each tool call's name, by id, for the `tool` messages that answer it.
    call_names: HashMap<String, String>,
    /// The engine carries the model's reasoning (`carryReasoning`): each assistant message's
    /// Thinking blocks still in the request go back as `reasoning_content`.
    carry: bool,
}

/// Translate a Messages request into a chat-completions body.
pub fn to_chat_request(req: &MessagesRequest) -> Value {
    let gemini = gemini_rules::is_gemini(&req.model);
    let names = tool_names(req);
    let call_names = req
        .messages
        .iter()
        .flat_map(|m| m.tool_uses().map(|(id, name, _)| (id.to_string(), name.to_string())))
        .collect();
    let w = Writing {
        gemini,
        gemini3: gemini_rules::is_gemini3_or_later(&req.model),
        names: &names,
        call_names,
        carry: req.carry_reasoning,
    };
    let mut messages = Vec::new();
    let system: Vec<&str> = req.system.iter().map(|b| b.text.as_str()).collect();
    if !system.is_empty() {
        messages.push(json!({"role": "system", "content": system.join("\n\n")}));
    }
    for m in &req.messages {
        push_message(&mut messages, m, &w);
    }
    let tools: Vec<Value> = req
        .tools
        .iter()
        .filter(|t| t.kind.is_none())
        .map(|t| {
            let mut f = json!({"name": names.sent(&t.name), "description": t.description});
            // Gemini takes a narrower schema, and none for a tool without arguments.
            let params = if gemini {
                gemini_rules::sanitize_schema(&t.input_schema)
            } else {
                let mut schema = t.input_schema.clone();
                with_properties(&mut schema);
                Some(schema)
            };
            if let Some(p) = params {
                f["parameters"] = p;
            }
            json!({"type": "function", "function": f})
        })
        .collect();
    let reasoning = is_reasoning_model(&req.model);
    // What `tool_choice` asks for, as chat completions spell it. `none` is the compaction
    // summary's: the tools go out of the request altogether, because an endpoint that drops
    // `tool_choice` (vLLM, llama.cpp and several gateways do) would otherwise still offer them,
    // and a reply that calls one wastes the request the conversation can least afford.
    let choice = tool_choice(req.tool_choice.as_ref());
    let tools = if choice.as_ref().is_some_and(Value::is_null) { vec![] } else { tools };
    let mut body = json!({
        "model": req.model,
        "messages": messages,
        "stream": true,
        "stream_options": {"include_usage": true},
    });
    // OpenAI's reasoning models take `max_completion_tokens` and only their
    // default temperature; everything else takes `max_tokens`.
    body[if reasoning { "max_completion_tokens" } else { "max_tokens" }] = json!(req.max_tokens);
    if !tools.is_empty() {
        body["tools"] = Value::Array(tools);
        if let Some(c) = choice.filter(|c| !c.is_null()) {
            body["tool_choice"] = c;
        }
    }
    if let Some(t) = req.temperature.filter(|_| !reasoning) {
        body["temperature"] = json!(t);
    }
    // The reasoning level, from the effort: Gemini's own levels (Google's endpoint and
    // OmniRoute both read `reasoning_effort`), OpenAI's for every other model (OpenAI's
    // reasoning models, and gateways such as LiteLLM and OpenRouter that pass it on).
    let effort = req.output_config.as_ref().and_then(|c| c.get("effort")).and_then(Value::as_str);
    let level = if gemini {
        effort.and_then(|e| gemini_rules::thinking_level(e, &req.model))
    } else {
        effort.and_then(reasoning_effort)
    };
    if let Some(level) = level {
        body["reasoning_effort"] = json!(level);
    }
    body
}

/// KodAct's effort as an OpenAI `reasoning_effort`: `low`, `medium` and `high` are the levels
/// every endpoint that takes one knows, so `xhigh` and `max` are sent as `high`.
fn reasoning_effort(effort: &str) -> Option<&'static str> {
    Some(match effort {
        "minimal" | "low" => "low",
        "medium" => "medium",
        "high" | "xhigh" | "max" => "high",
        _ => return None,
    })
}

/// `tool_choice` as chat completions take it: `Some(Value::Null)` means "no tools at all"
/// (the request goes out without a `tools` array), `None` means "say nothing, the endpoint's
/// own default". The Messages API's shapes (`auto`, `any`, `tool`) are translated; a shape
/// already in chat-completions form (a string, or `{"type":"function"}`) goes as it is.
pub(crate) fn tool_choice(choice: Option<&Value>) -> Option<Value> {
    let c = choice?;
    let kind = c.as_str().or_else(|| c.get("type").and_then(Value::as_str))?;
    match kind {
        "none" => Some(Value::Null),
        "auto" => Some(json!("auto")),
        "any" | "required" => Some(json!("required")),
        "tool" => {
            let name = c.get("name").and_then(Value::as_str)?;
            Some(json!({"type": "function", "function": {"name": name}}))
        }
        "function" => Some(c.clone()),
        _ => None,
    }
}

/// OpenAI's reasoning models: the o-series, GPT-5 and Codex. A gateway
/// (OmniRoute, OpenRouter, LiteLLM) puts a provider before the id
/// (`cx/gpt-5-codex`, `openai/o3`), so only the last segment is read.
pub fn is_reasoning_model(model: &str) -> bool {
    let id = model.rsplit('/').next().unwrap_or(model).to_ascii_lowercase();
    id.contains("codex")
        || id.starts_with("gpt-5")
        || ["o1", "o3", "o4"].iter().any(|p| id == *p || id.starts_with(&format!("{p}-")))
}

/// The length parameter a (lowercased) refusal names: the one it names first,
/// as in "'max_tokens' is not supported ... use 'max_completion_tokens'" or
/// "Unrecognized request argument: max_completion_tokens". Named alone, a
/// parameter counts as refused only in so many words: "max_tokens is too
/// large" is about its value, not its name.
fn refused_length_key(m: &str) -> Option<&'static str> {
    let refusal =
        ["unsupported", "not supported", "unrecognized", "unknown", "not permitted", "extra inputs", "not allowed"]
            .iter()
            .any(|w| m.contains(w));
    let (old, new) = (m.find("max_tokens"), m.find("max_completion_tokens"));
    match (old, new) {
        (Some(a), Some(b)) if a < b => Some("max_tokens"),
        (Some(_), None) if refusal => Some("max_tokens"),
        (_, Some(_)) if refusal || old.is_some() => Some("max_completion_tokens"),
        _ => None,
    }
}

/// Change the body as a refusal asks, when it names a parameter this client
/// sets: `max_tokens` for `max_completion_tokens` (OpenAI's reasoning models,
/// under any name a gateway gives them), no `temperature`, no
/// `stream_options`. True when something changed, so the request is worth
/// sending again.
pub fn adapt_to_refusal(body: &mut Value, err: &ApiError) -> bool {
    let ApiError::Http { status: 400 | 422, message, .. } = err else { return false };
    let m = message.to_ascii_lowercase();
    let Some(o) = body.as_object_mut() else { return false };
    let mut changed = false;
    if let Some(from) = refused_length_key(&m) {
        let to = if from == "max_tokens" { "max_completion_tokens" } else { "max_tokens" };
        if let Some(v) = o.remove(from) {
            o.insert(to.into(), v);
            changed = true;
        }
    }
    if m.contains("temperature") && o.remove("temperature").is_some() {
        changed = true;
    }
    if m.contains("stream_options") && o.remove("stream_options").is_some() {
        changed = true;
    }
    if m.contains("reasoning_effort") && o.remove("reasoning_effort").is_some() {
        changed = true;
    }
    changed
}

/// Put back what a provider attached (`provider` on a block, as the stream
/// reader kept it): `tool_call` keys onto the call, `function` keys onto its
/// function, `message` keys onto the message, unchanged.
fn restore_provider(provider: &Value, call: &mut Value, msg: &mut Value) {
    let put = |from: Option<&Value>, into: &mut Value| {
        if let (Some(Value::Object(f)), Some(o)) = (from, into.as_object_mut()) {
            for (k, v) in f {
                o.insert(k.clone(), v.clone());
            }
        }
    };
    put(provider.get("tool_call"), call);
    put(provider.get("function"), &mut call["function"]);
    put(provider.get("message"), msg);
}

fn push_message(out: &mut Vec<Value>, m: &Message, w: &Writing) {
    match m.role {
        Role::Assistant => {
            let text: String = m.content.iter().filter_map(|b| b.as_text()).collect::<Vec<_>>().join("");
            let mut msg =
                json!({"role": "assistant", "content": if text.is_empty() { Value::Null } else { json!(text) }});
            // Gemini's thoughts go back as it sent them (OmniRoute turns them into thought parts),
            // and any model's reasoning where the engine carries it (DeepSeek's thinking mode asks
            // for it back when tools are used).
            let thinking: String = m
                .content
                .iter()
                .filter_map(|b| match b {
                    ContentBlock::Thinking { thinking, .. } => Some(thinking.as_str()),
                    _ => None,
                })
                .collect();
            if (w.gemini || w.carry) && !thinking.is_empty() {
                msg["reasoning_content"] = json!(thinking);
            }
            let mut calls = vec![];
            for b in &m.content {
                if let ContentBlock::ToolUse { id, name, input, provider, .. } = b {
                    let mut call = json!({"id": id, "type": "function", "function": {
                        "name": w.names.sent(name), "arguments": input.to_string()
                    }});
                    if let Some(p) = provider {
                        restore_provider(p, &mut call, &mut msg);
                    }
                    // A call Gemini 3 never signed (another model's, an old
                    // session's): Google's placeholder, on the turn's first call.
                    let signed = provider.as_ref().and_then(crate::gemini::signature_of).is_some();
                    if w.gemini3 && calls.is_empty() && !signed {
                        call["extra_content"] =
                            json!({"google": {"thought_signature": crate::gemini::PLACEHOLDER_SIGNATURE}});
                    }
                    calls.push(call);
                }
            }
            // DeepSeek's API (and other strict validators) refuse an assistant message with neither
            // content nor tool calls ("content or tool_calls must be set"), which a reply that was
            // all reasoning would be: its content goes as "" instead of null.
            if calls.is_empty() && text.is_empty() {
                msg["content"] = json!("");
            }
            // Carried reasoning: DeepSeek's thinking mode asks for `reasoning_content` on every
            // earlier assistant message once tools are used, "even for turns where the model did
            // not perform a tool call". A reply whose reasoning is gone (none, or left out after a
            // model switch) gets a blank.
            if w.carry && msg.get("reasoning_content").is_none() {
                msg["reasoning_content"] = json!(" ");
            }
            if !calls.is_empty() {
                msg["tool_calls"] = Value::Array(calls);
            }
            out.push(msg);
        }
        Role::User => {
            let mut parts = Vec::new();
            // A tool message carries text only: pictures a tool returned
            // (Read on a screenshot) follow in the user message after it.
            let mut tool_images = Vec::new();
            let results = out.len();
            for b in &m.content {
                match b {
                    ContentBlock::ToolResult { tool_use_id, content, is_error, .. } => {
                        let mut text = tool_result_text(content, &mut tool_images);
                        // Chat completions has no error flag, so the text says it; once.
                        if is_error == &Some(true) && !text.starts_with("Error") {
                            text = format!("Error: {text}");
                        }
                        let mut tool = json!({"role": "tool", "tool_call_id": tool_use_id, "content": text});
                        // Some endpoints (Gemini's among them) match a result to its call by name too.
                        if let Some(name) = w.call_names.get(tool_use_id) {
                            tool["name"] = json!(w.names.sent(name));
                        }
                        out.push(tool);
                    }
                    ContentBlock::Text { text, .. } => parts.push(json!({"type": "text", "text": text})),
                    ContentBlock::Image { source, .. } => parts.extend(image_part(source)),
                    // No document block on this wire: the document's text instead.
                    ContentBlock::Document { source, title, .. } => {
                        parts.push(json!({"type": "text", "text": document_text(source, title.as_deref())}))
                    }
                    _ => {}
                }
            }
            if !tool_images.is_empty() {
                parts.push(json!({"type": "text", "text": "The tool results above returned these images:"}));
                parts.extend(tool_images);
            }
            // Carried reasoning: a chat template that keeps reasoning only after the person's last
            // message (DeepSeek-V3.2's, Qwen3's) would drop it at a user message here. KodAct's own
            // reminders that come with tool results go in the last result instead; the person's
            // words, pictures and documents stay a user message.
            let reminders = || {
                parts.iter().all(|p| {
                    p["type"] == "text"
                        && p["text"].as_str().is_some_and(|t| t.trim_start().starts_with("<system-reminder>"))
                })
            };
            if w.carry && out.len() > results && !parts.is_empty() && reminders() {
                let notes: Vec<&str> = parts.iter().filter_map(|p| p["text"].as_str()).collect();
                if let Some(last) = out.last_mut() {
                    let text = format!("{}\n\n{}", last["content"].as_str().unwrap_or_default(), notes.join("\n\n"));
                    last["content"] = json!(text);
                }
                parts.clear();
            }
            if !parts.is_empty() {
                out.push(json!({"role": "user", "content": parts}));
            }
        }
    }
}

fn image_part(source: &MediaSource) -> Option<Value> {
    match source {
        MediaSource::Base64 { media_type, data } => {
            Some(json!({"type": "image_url", "image_url": {"url": format!("data:{media_type};base64,{data}")}}))
        }
        MediaSource::Url { url } => Some(json!({"type": "image_url", "image_url": {"url": url}})),
        MediaSource::Text { .. } => None,
    }
}

/// A tool result as the text a `tool` message carries: documents become
/// their text; images are set aside for the user message that follows.
fn tool_result_text(content: &ToolResultContent, images: &mut Vec<Value>) -> String {
    match content {
        ToolResultContent::Text(s) => s.clone(),
        ToolResultContent::Blocks(blocks) => blocks
            .iter()
            .map(|b| match b {
                ContentBlock::Text { text, .. } => text.clone(),
                ContentBlock::Image { source, .. } => match image_part(source) {
                    Some(part) => {
                        images.push(part);
                        format!("[image {}: shown in the next message]", images.len())
                    }
                    None => "[image]".to_string(),
                },
                ContentBlock::Document { source, title, .. } => document_text(source, title.as_deref()),
                other => serde_json::to_string(other).unwrap_or_default(),
            })
            .collect::<Vec<_>>()
            .join("\n"),
    }
}

/// A document block as text: a PDF's extracted text, a text document as
/// it is. Never its base64.
pub(crate) fn document_text(source: &MediaSource, title: Option<&str>) -> String {
    use base64::Engine as _;
    let name = title.unwrap_or("document").replace('"', "'");
    let body = match source {
        MediaSource::Text { data, .. } => Some(data.clone()),
        MediaSource::Base64 { media_type, data } => {
            let bytes = base64::engine::general_purpose::STANDARD.decode(data.trim()).unwrap_or_default();
            if media_type == "application/pdf" {
                crate::pdf_text::extract(&bytes)
            } else if media_type.starts_with("text/") {
                Some(String::from_utf8_lossy(&bytes).into_owned())
            } else {
                None
            }
        }
        MediaSource::Url { url } => return format!("[Document \"{name}\" at {url}: this endpoint can't fetch it.]"),
    };
    match body {
        Some(text) => format!("<document title=\"{name}\">\n{text}\n</document>"),
        None => format!(
            "[Document \"{name}\": its text couldn't be read here (it may be scanned, or its fonts encoded). This endpoint can't take the file itself; try another tool, e.g. `pdftotext` or Python, on the file.]"
        ),
    }
}

/// Translates chat-completion chunks into Messages API stream events.
#[derive(Debug, Default)]
pub struct ChunkTranslator {
    started: bool,
    finished: bool,
    next_index: usize,
    /// (kind, block index, openai tool index)
    open: Option<(OpenKind, usize, Option<u64>)>,
    stop: Option<StopReason>,
    usage: Usage,
    model: String,
    /// A tool call was streamed: the turn ends in tool use whatever
    /// `finish_reason` says (some providers send "stop" with tool calls).
    saw_tool: bool,
    /// The open tool call's id: a delta with another id is another call,
    /// even at the same `index` (some endpoints send every call at 0).
    open_call_id: Option<String>,
    /// What each tool call carried besides its id, name and arguments, by
    /// block: Gemini's `extra_content`, a gateway's `thought_signature`.
    provider: HashMap<usize, Value>,
    /// The turn's first tool call's block, for a message-level signature.
    first_call: Option<usize>,
    /// A message-level signature seen before any tool call.
    pending_message: Option<Value>,
    /// Tool names as sent (aliases for Gemini), to map back.
    names: ToolNames,
    /// A Gemini model: `<thought>…</thought>` in content is thinking.
    gemini: bool,
    /// Inside a `<thought>` in content, and a tag cut across chunks, held back.
    in_thought: bool,
    held: String,
    /// Content after its first word: a `<think>` from here on is text.
    past_start: bool,
    /// The reply's text so far, while it may turn out to be thinking whose opening tag the
    /// server's template wrote itself; `None` once that is settled.
    unopened: Option<String>,
    /// Tool calls opened before the current one whose arguments aren't whole yet, as (index sent,
    /// block, id): some servers send two calls' arguments in turns.
    waiting: Vec<(u64, usize, Option<String>)>,
    /// The arguments of each open call so far.
    args: HashMap<usize, String>,
    /// The first half of a character a server cut in two (`\ud83d`), until its second comes.
    half: Option<String>,
}

/// Reasoning written into the reply by servers that don't separate it (a local model behind a
/// server without a reasoning parser): read as such only where the reply starts with it.
const THINK_TAGS: [(&str, &str); 2] = [("<think>", "</think>"), ("<thinking>", "</thinking>")];

/// JSON with the halves of a `\ud83d\ude00` pair that came in two chunks: valid again. `half` is
/// carried from one chunk to the next; one whose other half never comes becomes U+FFFD.
fn join_halves(data: &str, half: &mut Option<String>) -> String {
    let (mut out, mut rest) = (String::with_capacity(data.len()), data);
    let unit = |s: &str| -> Option<u32> {
        s.strip_prefix("\\u").and_then(|h| h.get(..4)).and_then(|h| u32::from_str_radix(h, 16).ok())
    };
    while let Some(at) = rest.find('\\') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let this = unit(rest);
        let next = rest.get(6..).and_then(unit);
        let (piece, len) = match (this, next) {
            (Some(0xD800..=0xDBFF), Some(0xDC00..=0xDFFF)) => (rest[..12].to_string(), 12),
            (Some(0xD800..=0xDBFF), _) => {
                *half = Some(rest[..6].to_string());
                (String::new(), 6)
            }
            (Some(0xDC00..=0xDFFF), _) => (half.take().map_or("\u{fffd}".into(), |h| h + &rest[..6]), 6),
            _ => {
                let len = rest.char_indices().nth(2).map_or(rest.len(), |(i, _)| i);
                (rest[..len].to_string(), len)
            }
        };
        out.push_str(&piece);
        rest = &rest[len..];
    }
    out + rest
}

/// A message's content as (text, is reasoning): a string, or the list of parts some servers send.
fn content_parts(content: &Value) -> Vec<(String, bool)> {
    match content {
        Value::String(s) => vec![(s.clone(), false)],
        Value::Array(parts) => parts
            .iter()
            .flat_map(|p| match p.get("thinking") {
                Some(t) => content_parts(t).into_iter().map(|(t, _)| (t, true)).collect(),
                None => p
                    .get("text")
                    .and_then(Value::as_str)
                    .map(|t| (t.to_string(), false))
                    .into_iter()
                    .collect::<Vec<_>>(),
            })
            .filter(|(t, _)| !t.is_empty())
            .collect(),
        _ => vec![],
    }
}

/// The keys a tool call has that are not its own (id, type, function, index):
/// what a provider attached. The same for its function (beyond name and arguments).
fn extra_keys(v: &Value, own: &[&str]) -> Option<Value> {
    let o = v.as_object()?;
    let extra: serde_json::Map<String, Value> =
        o.iter().filter(|(k, _)| !own.contains(&k.as_str())).map(|(k, v)| (k.clone(), v.clone())).collect();
    (!extra.is_empty()).then_some(Value::Object(extra))
}

/// Message-level signatures some gateways send with a tool-call turn.
const MESSAGE_SIGNATURES: [&str; 3] = ["thinking_signature", "thought_signature", "thoughtSignature"];

/// Tool-call ids for providers that send none, unique in this process.
static NEXT_CALL: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OpenKind {
    Text,
    Thinking,
    Tool,
}

/// How much of a payload that isn't JSON its error repeats.
const PARSE_ECHO: usize = 60;

impl ChunkTranslator {
    pub fn new(model: &str) -> Self {
        ChunkTranslator {
            model: model.into(),
            gemini: gemini_rules::is_gemini(model),
            unopened: Some(String::new()),
            ..Default::default()
        }
    }

    /// Map tool names the request sent as aliases back to the tools' names.
    pub fn with_tool_names(mut self, names: ToolNames) -> Self {
        self.names = names;
        self
    }

    /// Record provider data for a tool block and send it on.
    fn add_provider(&mut self, out: &mut Vec<StreamEvent>, index: usize, key: &str, data: Value) {
        let entry = self.provider.entry(index).or_insert_with(|| json!({}));
        let slot = entry.as_object_mut().expect("object").entry(key).or_insert_with(|| json!({}));
        if let (Some(a), Value::Object(b)) = (slot.as_object_mut(), data) {
            a.extend(b);
        }
        out.push(StreamEvent::ContentBlockDelta { index, delta: Delta::ProviderDelta { provider: entry.clone() } });
    }

    /// Text that may hold `<thought>…</thought>` (Gemini through an
    /// OpenAI-compatible endpoint): the thoughts as thinking, the rest as text.
    /// A tag cut across chunks is held back until it is whole.
    fn content(&mut self, out: &mut Vec<StreamEvent>, text: &str) {
        let mut rest = std::mem::take(&mut self.held) + text;
        while !rest.is_empty() {
            let tag = if self.in_thought { "</thought>" } else { "<thought>" };
            let (now, after) = match rest.find(tag) {
                Some(at) => (rest[..at].to_string(), Some(rest[at + tag.len()..].to_string())),
                None => {
                    // The end may be the start of a tag: hold it.
                    let keep = (1..tag.len()).rev().find(|n| rest.ends_with(&tag[..*n])).unwrap_or(0);
                    self.held = rest[rest.len() - keep..].to_string();
                    (rest[..rest.len() - keep].to_string(), None)
                }
            };
            if !now.is_empty() {
                if self.in_thought {
                    self.thinking(out, &now);
                } else {
                    self.text(out, &now);
                }
            }
            match after {
                Some(a) => {
                    self.in_thought = !self.in_thought;
                    rest = a;
                }
                None => break,
            }
        }
    }

    /// Text that may start with `<think>…</think>`: that is thinking, what follows is the reply.
    fn content_after_think(&mut self, out: &mut Vec<StreamEvent>, text: &str) {
        if self.past_start {
            return self.text_or_unopened_think(out, text);
        }
        let all = std::mem::take(&mut self.held) + text;
        let start = all.trim_start();
        if !self.in_thought {
            let Some((open, _)) = THINK_TAGS.iter().find(|(o, _)| start.starts_with(o)) else {
                if THINK_TAGS.iter().any(|(o, _)| o.starts_with(start)) {
                    self.held = all;
                } else {
                    self.past_start = true;
                    self.text_or_unopened_think(out, &all);
                }
                return;
            };
            self.in_thought = true;
            let rest = start[open.len()..].to_string();
            return self.content_after_think(out, &rest);
        }
        let close = THINK_TAGS.iter().filter_map(|(_, c)| all.find(c).map(|at| (at, c.len()))).min();
        match close {
            Some((at, len)) => {
                if !all[..at].is_empty() {
                    self.thinking(out, &all[..at]);
                }
                (self.in_thought, self.past_start, self.unopened) = (false, true, None);
                let reply = all[at + len..].trim_start();
                if !reply.is_empty() {
                    self.text(out, reply);
                }
            }
            None => {
                let longest = THINK_TAGS.iter().map(|(_, c)| c.len()).max().unwrap_or(0);
                let keep = (1..longest)
                    .rev()
                    .find(|n| THINK_TAGS.iter().any(|(_, c)| c.get(..*n).is_some_and(|h| all.ends_with(h))))
                    .unwrap_or(0);
                self.held = all[all.len() - keep..].to_string();
                if all.len() > keep {
                    self.thinking(out, &all[..all.len() - keep]);
                }
            }
        }
    }

    /// Text that may end in a `</think>` never opened: templates that put `<think>` in the prompt
    /// (DeepSeek-R1, QwQ) leave only the closing tag in the reply. It counts on a line of its own
    /// outside a code fence; the block sent as text so far then starts again as thinking.
    fn text_or_unopened_think(&mut self, out: &mut Vec<StreamEvent>, text: &str) {
        // A reply whose reasoning came apart, or that already called a tool, has its text as text.
        let mut said = match self.unopened.take() {
            Some(s) if self.next_index == 0 || matches!(self.open, Some((OpenKind::Text, 0, _))) => s,
            _ => return self.text(out, text),
        };
        let all = std::mem::take(&mut self.held) + text;
        let from = said.len();
        said.push_str(&all);
        // Where the reasoning ends, and whether what follows has yet to say that it does.
        let close = THINK_TAGS.iter().flat_map(|(open, c)| {
            let said = &said;
            said[from..].match_indices(c).filter_map(move |(i, _)| {
                let at = from + i;
                let (before, after) = (&said[..at], &said[at + c.len()..]);
                if !before.matches("```").count().is_multiple_of(2) {
                    return None;
                }
                // An empty thought: the reply starts with the tag.
                if before.trim().is_empty() {
                    return Some((at, c.len(), !after.trim().is_empty()));
                }
                if before.trim_end_matches([' ', '\t']).ends_with('\n') {
                    return Some((at, c.len(), true));
                }
                // At a line's end, right after its last word, with an empty line below: no
                // sentence that names the tag, and no `<think>a</think>` shown as an example.
                let ends = !before.ends_with(|c: char| c.is_whitespace() || "`'\"".contains(c))
                    && before.rsplit(c).next().is_some_and(|b| !b.contains(open));
                let below = after.replace('\r', "");
                match ends && (below.starts_with("\n\n") || "\n\n".starts_with(&below)) {
                    true => Some((at, c.len(), below.starts_with("\n\n"))),
                    false => None,
                }
            })
        });
        match close.min() {
            Some((at, len, true)) => {
                let reply = said[at + len..].trim_start().to_string();
                self.was_thought(out, said[..at].trim_end());
                if !reply.is_empty() {
                    self.text(out, &reply);
                }
                return;
            }
            // What comes next decides: hold the tag.
            Some((at, _, false)) => {
                let now = said[from..at].to_string();
                self.held = said[at..].to_string();
                said.truncate(at);
                self.unopened = Some(said);
                if !now.is_empty() {
                    self.text(out, &now);
                }
                return;
            }
            None => {}
        }
        // The end may be the start of a tag: hold it.
        let keep = (1.."</thinking>".len())
            .rev()
            .find(|n| THINK_TAGS.iter().any(|(_, c)| c.get(..*n).is_some_and(|h| all.ends_with(h))))
            .unwrap_or(0);
        said.truncate(said.len() - keep);
        self.unopened = Some(said);
        self.held = all[all.len() - keep..].to_string();
        if all.len() > keep {
            self.text(out, &all[..all.len() - keep]);
        }
    }

    /// The text sent so far was reasoning: its block starts again as that.
    fn was_thought(&mut self, out: &mut Vec<StreamEvent>, thought: &str) {
        let block = ContentBlock::Thinking { thinking: thought.into(), signature: String::new() };
        if self.next_index > 0 {
            out.push(StreamEvent::ContentBlockStart { index: 0, content_block: block });
            self.open = Some((OpenKind::Thinking, 0, None));
        } else if !thought.is_empty() {
            self.open(out, OpenKind::Thinking, block, None);
        }
    }

    /// A tool call after a held `</think>`: the text before the tag was reasoning.
    fn settle_held_tag(&mut self, out: &mut Vec<StreamEvent>) {
        if THINK_TAGS.iter().any(|(_, c)| self.held.trim() == *c) {
            if let Some(said) = self.unopened.take() {
                self.held.clear();
                self.was_thought(out, said.trim_end());
            }
        }
    }

    fn thinking(&mut self, out: &mut Vec<StreamEvent>, r: &str) {
        let index = match self.open {
            Some((OpenKind::Thinking, i, _)) => i,
            _ => self.open(
                out,
                OpenKind::Thinking,
                ContentBlock::Thinking { thinking: String::new(), signature: String::new() },
                None,
            ),
        };
        out.push(StreamEvent::ContentBlockDelta { index, delta: Delta::ThinkingDelta { thinking: r.into() } });
    }

    fn text(&mut self, out: &mut Vec<StreamEvent>, text: &str) {
        let index = match self.open {
            Some((OpenKind::Text, i, _)) => i,
            _ => self.open(out, OpenKind::Text, ContentBlock::text(""), None),
        };
        out.push(StreamEvent::ContentBlockDelta { index, delta: Delta::TextDelta { text: text.into() } });
    }

    fn ensure_started(&mut self, out: &mut Vec<StreamEvent>, id: Option<&str>) {
        if !self.started {
            self.started = true;
            out.push(StreamEvent::MessageStart {
                message: ApiMessage {
                    id: id.unwrap_or("chatcmpl").to_string(),
                    kind: "message".into(),
                    role: Role::Assistant,
                    model: self.model.clone(),
                    content: vec![],
                    stop_reason: None,
                    stop_sequence: None,
                    usage: Usage::default(),
                },
            });
        }
    }

    fn close(&mut self, out: &mut Vec<StreamEvent>) {
        if let Some((kind, index, tool)) = self.open.take() {
            // A call left with half its arguments isn't over: the rest may come after another's.
            let half = self.args.get(&index).is_some_and(|a| serde_json::from_str::<Value>(a).is_err());
            match tool.filter(|_| kind == OpenKind::Tool && half && !self.finished) {
                Some(t) => self.waiting.push((t, index, self.open_call_id.take())),
                None => out.push(StreamEvent::ContentBlockStop { index }),
            }
        }
    }

    fn open(&mut self, out: &mut Vec<StreamEvent>, kind: OpenKind, block: ContentBlock, tool: Option<u64>) -> usize {
        self.close(out);
        let index = self.next_index;
        self.next_index += 1;
        out.push(StreamEvent::ContentBlockStart { index, content_block: block });
        self.open = Some((kind, index, tool));
        index
    }

    /// Feed one `data:` payload.
    pub fn push(&mut self, data: &str) -> Result<Vec<StreamEvent>, ApiError> {
        let mut out = Vec::new();
        if data.trim() == "[DONE]" {
            self.finish_into(&mut out);
            return Ok(out);
        }
        // The error names the start of what came: enough to recognise it, not a page of JSON.
        let parsed = match serde_json::from_str(data) {
            Err(_) if self.half.is_some() || data.contains("\\u") => {
                serde_json::from_str(&join_halves(data, &mut self.half))
            }
            p => p,
        };
        let v: Value = parsed.map_err(|e| {
            let start: String = data.chars().take(PARSE_ECHO).collect();
            let more = if data.chars().count() > PARSE_ECHO { "…" } else { "" };
            ApiError::Parse(format!("{e}; the stream sent {start}{more}"))
        })?;
        if let Some(err) = v.get("error") {
            return Err(ApiError::Stream {
                kind: "api_error".into(),
                message: err.get("message").and_then(Value::as_str).unwrap_or("unknown error").into(),
            });
        }
        self.ensure_started(&mut out, v.get("id").and_then(Value::as_str));
        if let Some(u) = v.get("usage").filter(|u| !u.is_null()) {
            self.usage.input_tokens = u.get("prompt_tokens").and_then(Value::as_u64).unwrap_or(0);
            self.usage.output_tokens = u.get("completion_tokens").and_then(Value::as_u64).unwrap_or(0);
            self.usage.reasoning_output_tokens =
                u.pointer("/completion_tokens_details/reasoning_tokens").and_then(Value::as_u64).unwrap_or(0);
            if let Some(c) = u.pointer("/prompt_tokens_details/cached_tokens").and_then(Value::as_u64) {
                self.usage.cache_read_input_tokens = c;
                self.usage.input_tokens = self.usage.input_tokens.saturating_sub(c);
            }
        }
        let Some(choice) = v.pointer("/choices/0") else { return Ok(out) };
        let delta = choice.get("delta").cloned().unwrap_or(Value::Null);
        let reasoning = delta.get("reasoning_content").or_else(|| delta.get("reasoning")).and_then(Value::as_str);
        if let Some(r) = reasoning.filter(|r| !r.is_empty()) {
            self.thinking(&mut out, r);
        }
        for (text, reasoning) in content_parts(&delta["content"]).iter().filter(|(t, _)| !t.is_empty()) {
            if *reasoning {
                self.thinking(&mut out, text);
            } else if self.gemini {
                self.content(&mut out, text);
            } else {
                self.content_after_think(&mut out, text);
            }
        }
        // A signature some gateways send on the message, not the call: it
        // belongs to the turn's first tool call.
        let message_sig: serde_json::Map<String, Value> = MESSAGE_SIGNATURES
            .iter()
            .filter_map(|k| {
                delta.get(*k).filter(|v| v.as_str().is_some_and(|s| !s.is_empty())).map(|v| (k.to_string(), v.clone()))
            })
            .collect();
        if !message_sig.is_empty() {
            match self.first_call {
                Some(i) => self.add_provider(&mut out, i, "message", Value::Object(message_sig)),
                None => self.pending_message = Some(Value::Object(message_sig)),
            }
        }
        if let Some(calls) = delta.get("tool_calls").and_then(Value::as_array) {
            if !calls.is_empty() {
                self.settle_held_tag(&mut out);
            }
            for call in calls {
                let tidx = call.get("index").and_then(Value::as_u64).unwrap_or(0);
                let call_id = call.get("id").and_then(Value::as_str).filter(|i| !i.is_empty());
                let same_call = call_id.is_none() || call_id == self.open_call_id.as_deref();
                let index = match self.open {
                    Some((OpenKind::Tool, i, Some(t))) if t == tidx && same_call => i,
                    // More of a call another one came between.
                    _ if self
                        .waiting
                        .iter()
                        .any(|w| w.0 == tidx && (call_id.is_none() || call_id == w.2.as_deref())) =>
                    {
                        let same = |w: &(u64, usize, Option<String>)| {
                            w.0 == tidx && (call_id.is_none() || call_id == w.2.as_deref())
                        };
                        let at = self.waiting.iter().rposition(same).unwrap_or(0);
                        let (t, i, id) = self.waiting.remove(at);
                        self.close(&mut out);
                        self.open = Some((OpenKind::Tool, i, Some(t)));
                        self.open_call_id = id;
                        i
                    }
                    _ => {
                        // Without an id, results couldn't be matched to calls: give one.
                        let id = call_id.map(str::to_string).unwrap_or_else(|| {
                            format!("call_forge_{}", NEXT_CALL.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
                        });
                        let sent = call.pointer("/function/name").and_then(Value::as_str).unwrap_or("");
                        let name = self.names.original(sent);
                        self.saw_tool = true;
                        let i = self.open(
                            &mut out,
                            OpenKind::Tool,
                            ContentBlock::ToolUse {
                                id: id.clone(),
                                name,
                                input: json!({}),
                                cache_control: None,
                                provider: None,
                            },
                            Some(tidx),
                        );
                        self.open_call_id = Some(id);
                        if self.first_call.is_none() {
                            self.first_call = Some(i);
                            if let Some(m) = self.pending_message.take() {
                                self.add_provider(&mut out, i, "message", m);
                            }
                        }
                        i
                    }
                };
                // What the call carries besides its own fields goes back with it, unchanged.
                if let Some(extra) = extra_keys(call, &["id", "type", "function", "index"]) {
                    self.add_provider(&mut out, index, "tool_call", extra);
                }
                if let Some(extra) = call.get("function").and_then(|f| extra_keys(f, &["name", "arguments"])) {
                    self.add_provider(&mut out, index, "function", extra);
                }
                // Arguments come as JSON text, in pieces; some providers send
                // the object itself, whole.
                let args = match call.pointer("/function/arguments") {
                    Some(Value::String(a)) => a.clone(),
                    Some(o @ Value::Object(_)) => o.to_string(),
                    _ => String::new(),
                };
                if !args.is_empty() {
                    self.args.entry(index).or_default().push_str(&args);
                    out.push(StreamEvent::ContentBlockDelta {
                        index,
                        delta: Delta::InputJsonDelta { partial_json: args },
                    });
                }
            }
        }
        if let Some(reason) = choice.get("finish_reason").and_then(Value::as_str) {
            self.stop = Some(match reason {
                "tool_calls" | "function_call" => StopReason::ToolUse,
                "length" => StopReason::MaxTokens,
                "content_filter" => StopReason::Refusal,
                _ => StopReason::EndTurn,
            });
        }
        Ok(out)
    }

    /// A whole completion (`"object": "chat.completion"`), from a server that
    /// answered a streaming request without streaming: its message as one
    /// chunk, then the end.
    pub fn push_completion(&mut self, body: &Value) -> Result<Vec<StreamEvent>, ApiError> {
        let mut message = body.pointer("/choices/0/message").cloned().unwrap_or(Value::Null);
        if let Some(calls) = message.get_mut("tool_calls").and_then(Value::as_array_mut) {
            for (i, c) in calls.iter_mut().enumerate() {
                if c.get("index").is_none() {
                    c["index"] = json!(i);
                }
            }
        }
        let mut chunk = json!({
            "id": body.get("id"),
            "usage": body.get("usage"),
            "choices": [{"delta": message, "finish_reason": body.pointer("/choices/0/finish_reason")}],
        });
        if let Some(e) = body.get("error") {
            chunk["error"] = e.clone();
        }
        let mut out = self.push(&chunk.to_string())?;
        self.finish_into(&mut out);
        Ok(out)
    }

    /// The body ended. After `[DONE]`, nothing more; with a finish reason but no `[DONE]` (some
    /// servers leave it out), the reply is closed as complete. With neither, the stream was cut
    /// (a proxy or the network dropped it): said so, so the request is sent again instead of
    /// half a reply being taken for the whole of it.
    pub fn end_of_body(&mut self) -> Vec<Result<StreamEvent, ApiError>> {
        if self.finished {
            return vec![];
        }
        if self.stop.is_none() {
            return vec![Err(ApiError::Parse("stream ended before a finish reason or [DONE]".into()))];
        }
        let mut out = Vec::new();
        self.finish_into(&mut out);
        out.into_iter().map(Ok).collect()
    }

    /// Close everything; idempotent.
    pub fn finish_into(&mut self, out: &mut Vec<StreamEvent>) {
        if self.finished {
            return;
        }
        self.finished = true;
        self.ensure_started(out, None);
        // Text held back as a possible tag start was text after all.
        let held = std::mem::take(&mut self.held);
        if !held.is_empty() {
            if self.in_thought {
                self.thinking(out, &held);
            } else {
                self.text(out, &held);
            }
        }
        self.close(out);
        for (_, index, _) in std::mem::take(&mut self.waiting) {
            out.push(StreamEvent::ContentBlockStop { index });
        }
        let stop = match self.stop {
            None | Some(StopReason::EndTurn) if self.saw_tool => StopReason::ToolUse,
            s => s.unwrap_or(StopReason::EndTurn),
        };
        out.push(StreamEvent::MessageDelta {
            delta: MessageDeltaBody { stop_reason: Some(stop), stop_sequence: None },
            usage: self.usage.clone(),
        });
        out.push(StreamEvent::MessageStop);
    }
}

/// Model ids from an OpenAI-style `GET /models` answer (`{"data": [{"id": ...}]}`), sorted.
pub fn model_ids(body: &Value) -> Vec<String> {
    let mut ids: Vec<String> =
        body["data"].as_array().into_iter().flatten().filter_map(|m| m["id"].as_str().map(str::to_string)).collect();
    ids.sort();
    ids.dedup();
    ids
}

/// The limits a model-list entry reports, under the names gateways use
/// (OpenRouter `context_length`, vLLM `max_model_len`, LiteLLM `max_input_tokens`, ...).
pub fn listed_limits(entry: &Value) -> crate::models::Limits {
    // A whole number, also when a gateway sends it as text ("32768") or a decimal (32768.0).
    let count = |v: &Value| -> Option<u64> {
        v.as_u64()
            .or_else(|| v.as_f64().filter(|f| f.fract() == 0.0 && *f > 0.0 && *f < 1e12).map(|f| f as u64))
            .or_else(|| v.as_str().and_then(|s| s.trim().replace('_', "").parse().ok()))
    };
    let first = |paths: &[&str]| paths.iter().find_map(|p| entry.pointer(p).and_then(count)).filter(|n| *n > 0);
    crate::models::Limits {
        context_window: first(&[
            "/context_length",
            "/context_window",
            "/max_model_len",
            "/max_context_length",
            "/max_input_tokens",
            "/top_provider/context_length",
            "/model_info/max_input_tokens",
        ]),
        max_output: first(&[
            "/max_output_tokens",
            "/max_completion_tokens",
            "/top_provider/max_completion_tokens",
            "/model_info/max_output_tokens",
        ])
        .map(|n| n.min(u64::from(u32::MAX)) as u32),
    }
}

/// Record the limits LiteLLM's `/model/info` gives each model (`model_name`, with
/// `model_info.max_input_tokens` and `max_output_tokens`): the window for models without one
/// yet, the reply limit whenever it states one. True when the page held at least one model.
pub fn record_model_info(body: &Value) -> bool {
    let mut any = false;
    for m in body["data"].as_array().into_iter().flatten() {
        let Some(id) = m["model_name"].as_str() else { continue };
        any = true;
        let l = listed_limits(m);
        let l = crate::models::Limits {
            context_window: l.context_window.filter(|_| crate::models::window_unknown(id)),
            max_output: l.max_output,
        };
        if l != crate::models::Limits::default() {
            crate::models::listed_limits(id, l);
        }
    }
    any
}

/// Record the limits each listed model reports, so compaction uses the real window.
pub fn record_listed_limits(body: &Value) {
    for m in body["data"].as_array().into_iter().flatten() {
        if let Some(id) = m["id"].as_str() {
            let l = listed_limits(m);
            if l != crate::models::Limits::default() {
                crate::models::listed_limits(id, l);
            }
        }
    }
}

#[async_trait::async_trait]
impl Provider for OpenAiProvider {
    fn name(&self) -> &str {
        "openai"
    }

    /// `push_message` sends reasoning back on its own only to Gemini models (as
    /// `reasoning_content`); to any model when the request carries it (`carry_reasoning`).
    fn resends_reasoning(&self, model: &str) -> bool {
        gemini_rules::is_gemini(model)
    }

    fn origin(&self) -> Option<crate::auth::Origin> {
        Some(self.config.origin())
    }

    fn base_url(&self) -> Option<String> {
        Some(crate::auth::display_url(&self.config.base_url))
    }

    async fn list_models(&self) -> Option<Result<Vec<String>, ApiError>> {
        let url = format!("{}/models", self.config.base_url.trim_end_matches('/'));
        let mut rb = self.http.get(&url).timeout(Duration::from_secs(15));
        rb = self.authed(rb);
        let r = async {
            let res = rb.send().await.map_err(crate::messages::network_error)?;
            if !res.status().is_success() {
                return Err(http_error(res).await);
            }
            let body: Value = res.json().await.map_err(|e| ApiError::Parse(e.to_string()))?;
            record_listed_limits(&body);
            let ids = model_ids(&body);
            // A LiteLLM gateway lists no limits in /models but keeps them per model in
            // /model/info (`max_input_tokens`, `max_output_tokens`): ask there when a model
            // lacks its window or its reply limit.
            if ids.iter().any(|id| crate::models::window_unknown(id) || crate::models::stated_max_output(id).is_none())
            {
                self.read_model_info().await;
            }
            Ok(ids)
        }
        .await;
        Some(r.map_err(|e| e.with_origin(self.config.origin())))
    }

    async fn stream(&self, request: MessagesRequest, cancel: CancellationToken) -> Result<EventStream, ApiError> {
        let mut body = to_chat_request(&request);
        if let Some(r) = self.refused.lock().ok().and_then(|m| m.get(&request.model).cloned()) {
            apply_refused(&mut body, &r);
        }
        // The level asked for (`--effort`), as the endpoint said it takes it.
        let wanted = request.output_config.as_ref().and_then(|c| c.get("effort")).and_then(Value::as_str);
        if let Some(w) = wanted {
            let known = self.efforts.lock().ok().and_then(|m| m.get(&request.model).cloned());
            if let Some(setting) = known.and_then(|a| crate::effort_levels::pick(w, &a)) {
                crate::effort_levels::apply(&mut body, setting);
            }
        }
        // The user's own fields for this model (`requestParams`) go on last: they win.
        crate::request_params::apply(&request.model, &mut body);
        let url = format!("{}/chat/completions", self.config.base_url.trim_end_matches('/'));
        let idle = crate::messages::idle_limit(self.config.timeout, &request);
        let mut attempt = 0;
        // Another try with the body each refusal asks for (see `adapt_to_refusal`),
        // a few times at most: each one takes a key out or swaps a length name.
        let mut adaptations = 0;
        let mut refused_now: Vec<String> = Vec::new();
        let resp = loop {
            let mut rb = self.http.post(&url).json(&body);
            rb = self.authed(rb);
            let res = tokio::select! {
                _ = cancel.cancelled() => return Err(ApiError::Cancelled),
                r = crate::messages::within(idle, async { rb.send().await.map_err(crate::messages::network_error) }) => r,
            };
            let res = match res {
                Ok(r) if r.status().is_success() => Ok(r),
                Ok(r) => Err(http_error(r).await),
                Err(e) => Err(e),
            };
            match res {
                Ok(r) => break r,
                // A refused level, with the levels it takes: the closest one, not none at all.
                Err(e) if adaptations < 3 && self.adapt_effort(&request.model, wanted, &mut body, &e) => {
                    tracing::warn!(error = %e, "the endpoint refused the reasoning level; sending the closest one it takes");
                    adaptations += 1;
                }
                Err(e)
                    if adaptations < 3 && {
                        let before = body.clone();
                        // A length name refused again after it was swapped away: a
                        // gateway turns one name into the other, so refuse both.
                        let again = match &e {
                            ApiError::Http { status: 400 | 422, message, .. } => {
                                refused_length_key(&message.to_ascii_lowercase())
                                    .filter(|k| refused_now.iter().any(|r| r == k) && body.get(k).is_none())
                            }
                            _ => None,
                        };
                        if again.is_some() {
                            for k in LENGTH_KEYS {
                                if !refused_now.iter().any(|r| r == k) {
                                    refused_now.push(k.to_string());
                                }
                            }
                        }
                        (adapt_to_refusal(&mut body, &e) || again.is_some()) && {
                            for k in dropped_keys(&before, &body) {
                                if !refused_now.contains(&k) {
                                    refused_now.push(k);
                                }
                            }
                            apply_refused(&mut body, &refused_now);
                            // Remembered for this model's later turns.
                            if let Ok(mut m) = self.refused.lock() {
                                let keys = m.entry(request.model.clone()).or_default();
                                for k in &refused_now {
                                    if !keys.contains(k) {
                                        keys.push(k.clone());
                                    }
                                }
                            }
                            true
                        }
                    } =>
                {
                    tracing::warn!(error = %e, "the endpoint refused a parameter; sending again without it");
                    adaptations += 1;
                }
                Err(e) if e.retries_quickly() && attempt < self.config.max_retries => {
                    let retry_after = match &e {
                        ApiError::Http { retry_after, .. } => *retry_after,
                        _ => None,
                    };
                    tracing::warn!(attempt, error = %e, "retrying API request");
                    tokio::select! {
                        _ = cancel.cancelled() => return Err(ApiError::Cancelled),
                        _ = tokio::time::sleep(backoff_delay(attempt, retry_after)) => {}
                    }
                    attempt += 1;
                }
                Err(e) => return Err(e.with_origin(self.config.origin())),
            }
        };
        let mut tr = ChunkTranslator::new(&request.model).with_tool_names(tool_names(&request));
        // Asked to stream, some servers answer with the whole completion.
        let whole = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|ct| ct.contains("application/json"));
        if whole {
            let body: Value = crate::messages::within(idle, async {
                resp.json().await.map_err(|e| ApiError::Parse(format!("a whole completion: {e}")))
            })
            .await?;
            let events = tr.push_completion(&body)?;
            return Ok(Box::pin(futures::stream::iter(events.into_iter().map(Ok))));
        }
        Ok(spawn_sse_pump(resp, cancel, idle, move |ev| match ev {
            Some(ev) => match tr.push(&ev.data) {
                Ok(events) => events.into_iter().map(Ok).collect(),
                Err(e) => vec![Err(e)],
            },
            None => tr.end_of_body(),
        }))
    }
}

#[cfg(test)]
mod tests {
    /// LiteLLM's /model/info: a window per model name, read only for models without one.
    #[test]
    fn litellm_model_info_gives_each_model_its_window() {
        let body = json!({"data": [
            {"model_name": "info-small", "litellm_params": {"model": "hosted_vllm/Qwen"}, "model_info": {"max_input_tokens": 100000, "max_output_tokens": 32000}},
            {"model_name": "info-large", "model_info": {"max_input_tokens": 1000000}},
            {"model_name": "info-none", "model_info": {"max_input_tokens": null}}
        ]});
        assert!(record_model_info(&body));
        let w = |id: &str| crate::models::model_info_or_default(id).context_window;
        assert_eq!((w("info-small"), crate::models::model_info_or_default("info-small").max_output), (100_000, 32_000));
        assert_eq!(w("info-large"), 1_000_000);
        assert!(crate::models::window_unknown("info-none"));
        assert!(!record_model_info(&json!({"data": [{"id": "not-model-info"}]})), "another server's page");
        // A model whose window is known already still gets the reply limit the page states.
        crate::models::listed_limits(
            "info-window-known",
            crate::models::Limits { context_window: Some(524_288), max_output: None },
        );
        record_model_info(
            &json!({"data": [{"model_name": "info-window-known", "model_info": {"max_input_tokens": 1000, "max_output_tokens": 65536}}]}),
        );
        let info = crate::models::model_info_or_default("info-window-known");
        assert_eq!((info.context_window, info.max_output), (524_288, 65_536));
        assert_eq!(crate::models::stated_max_output("info-window-known"), Some(65_536));
    }

    use super::*;
    use crate::MessageAccumulator;

    fn b64(b: &[u8]) -> String {
        use base64::Engine as _;
        base64::engine::general_purpose::STANDARD.encode(b)
    }

    const PDF: &[u8] = b"%PDF-1.4\n4 0 obj << /Length 44 >>\nstream\nBT 72 720 Td (Total due: 1,234.50 EUR) Tj ET\nendstream\nendobj\n%%EOF";

    /// How history is written for a model that isn't Gemini.
    fn plain() -> Writing<'static> {
        static NAMES: std::sync::OnceLock<ToolNames> = std::sync::OnceLock::new();
        Writing {
            gemini: false,
            gemini3: false,
            names: NAMES.get_or_init(ToolNames::default),
            call_names: HashMap::new(),
            carry: false,
        }
    }

    fn pdf_block() -> ContentBlock {
        ContentBlock::Document {
            source: MediaSource::Base64 { media_type: "application/pdf".into(), data: b64(PDF) },
            title: Some("invoice.pdf".into()),
            cache_control: None,
        }
    }

    #[test]
    fn a_pdf_reaches_an_openai_endpoint_as_its_text() {
        let mut out = vec![];
        push_message(&mut out, &Message::user(vec![ContentBlock::text("What is the total?"), pdf_block()]), &plain());
        let parts = out[0]["content"].as_array().unwrap();
        assert_eq!(parts.len(), 2, "the document is not dropped");
        assert_eq!(parts[1]["text"], "<document title=\"invoice.pdf\">\nTotal due: 1,234.50 EUR\n</document>");
    }

    #[test]
    fn a_tool_result_never_carries_base64_and_its_images_follow() {
        let png = ContentBlock::Image {
            source: MediaSource::Base64 { media_type: "image/png".into(), data: "iVBORw0KGgo=".into() },
            cache_control: None,
        };
        let m = Message::user(vec![
            ContentBlock::ToolResult {
                tool_use_id: "t1".into(),
                content: ToolResultContent::Blocks(vec![pdf_block()]),
                is_error: None,
                cache_control: None,
            },
            ContentBlock::ToolResult {
                tool_use_id: "t2".into(),
                content: ToolResultContent::Blocks(vec![png]),
                is_error: None,
                cache_control: None,
            },
        ]);
        let mut out = vec![];
        push_message(&mut out, &m, &plain());
        assert_eq!(out[0]["role"], "tool");
        let t1 = out[0]["content"].as_str().unwrap();
        assert!(t1.contains("Total due: 1,234.50 EUR") && !t1.contains(&b64(PDF)), "{t1}");
        assert_eq!(out[1]["content"], "[image 1: shown in the next message]");
        // Tool messages first, then one user message with the picture.
        assert_eq!(out[2]["role"], "user");
        assert_eq!(out[2]["content"][1]["image_url"]["url"], "data:image/png;base64,iVBORw0KGgo=");
    }

    #[test]
    fn an_unreadable_pdf_is_named_not_dropped() {
        let doc = ContentBlock::Document {
            source: MediaSource::Base64 { media_type: "application/pdf".into(), data: b64(b"%PDF-1.4 no text") },
            title: Some("scan.pdf".into()),
            cache_control: None,
        };
        let mut out = vec![];
        push_message(&mut out, &Message::user(vec![doc]), &plain());
        let t = out[0]["content"][0]["text"].as_str().unwrap();
        assert!(t.starts_with("[Document \"scan.pdf\": its text couldn't be read here"), "{t}");
    }

    #[test]
    fn reads_context_windows_from_a_models_listing() {
        let body = json!({"data": [
            {"id": "router-model", "context_length": 163_840, "top_provider": {"max_completion_tokens": 8192}},
            {"id": "vllm-model", "max_model_len": 32_768},
            {"id": "plain"}
        ]});
        let l = listed_limits(&body["data"][0]);
        assert_eq!((l.context_window, l.max_output), (Some(163_840), Some(8192)));
        assert_eq!(listed_limits(&body["data"][1]).context_window, Some(32_768));
        assert_eq!(listed_limits(&body["data"][2]), crate::models::Limits::default());
        // Text and decimals are read as numbers; nothing else is.
        for (v, want) in
            [(json!("32768"), Some(32_768)), (json!(32_768.0), Some(32_768)), (json!(" 131_072 "), Some(131_072))]
        {
            assert_eq!(listed_limits(&json!({"id": "x", "max_model_len": v})).context_window, want);
        }
        for v in [json!(0), json!(-1), json!(32_768.5), json!("lots"), json!(null), json!([1])] {
            assert_eq!(listed_limits(&json!({"id": "x", "max_model_len": v})).context_window, None, "{v}");
        }
        record_listed_limits(&body);
        assert_eq!(crate::models::model_info_or_default("vllm-model").context_window, 32_768);
    }

    #[test]
    fn reads_model_ids_from_a_models_listing() {
        let body =
            json!({"object": "list", "data": [{"id": "qwen3-coder"}, {"id": "llama-4"}, {"id": "llama-4"}, {"x": 1}]});
        assert_eq!(model_ids(&body), ["llama-4", "qwen3-coder"]);
        assert!(model_ids(&json!({})).is_empty());
    }
    use kodact_types::{SystemBlock, ToolSpec};

    fn http_400(message: &str) -> ApiError {
        ApiError::Http {
            status: 400,
            kind: "invalid_request_error".into(),
            message: message.into(),
            retry_after: None,
            url: String::new(),
            origin: None,
        }
    }

    #[test]
    fn knows_openai_reasoning_models_behind_any_gateway() {
        for id in [
            "gpt-5",
            "gpt-5-codex",
            "gpt-5.1-codex-mini",
            "o3",
            "o4-mini",
            "o1",
            "cx/gpt-5-codex",
            "openai/o3-pro",
            "codex-mini-latest",
            "GPT-5",
        ] {
            assert!(is_reasoning_model(id), "{id}");
        }
        for id in [
            "gpt-4o",
            "gpt-4.1",
            "qwen3-coder:30b",
            "auto/best-coding",
            "oc/big-pickle",
            "o",
            "omni-moderation",
            "llama-3.3-70b",
        ] {
            assert!(!is_reasoning_model(id), "{id}");
        }
    }

    #[test]
    fn reasoning_models_get_max_completion_tokens_and_no_temperature() {
        let req = |model: &str| MessagesRequest {
            model: model.into(),
            max_tokens: 1000,
            messages: vec![Message::user_text("hi")],
            system: vec![],
            tools: vec![],
            tool_choice: None,
            thinking: None,
            temperature: Some(0.2),
            metadata: None,
            output_config: None,
            speed: None,
            stream: true,
            betas: vec![],
            carry_reasoning: false,
        };
        let b = to_chat_request(&req("cx/gpt-5-codex"));
        assert_eq!(b["max_completion_tokens"], 1000);
        assert!(b.get("max_tokens").is_none() && b.get("temperature").is_none(), "{b}");
        let b = to_chat_request(&req("gpt-4o"));
        assert_eq!(b["max_tokens"], 1000);
        assert!((b["temperature"].as_f64().unwrap() - 0.2).abs() < 1e-6, "{b}");
        assert!(b.get("max_completion_tokens").is_none());
    }

    #[test]
    fn a_refused_parameter_is_changed_once_as_asked() {
        // OpenAI's words, for a reasoning model under a name nobody recognises.
        let mut b = json!({"model": "dva/anything", "max_tokens": 64, "temperature": 0.5, "stream_options": {"include_usage": true}});
        let e = http_400("Unsupported parameter: 'max_tokens' is not supported with this model. Use 'max_completion_tokens' instead.");
        assert!(adapt_to_refusal(&mut b, &e));
        assert_eq!(b["max_completion_tokens"], 64);
        assert!(b.get("max_tokens").is_none());
        // Already as asked: nothing more to change, so no endless retrying.
        assert!(!adapt_to_refusal(&mut b, &e));
        let e = http_400("Unsupported value: 'temperature' does not support 0.5 with this model. Only the default (1) value is supported.");
        assert!(adapt_to_refusal(&mut b, &e) && b.get("temperature").is_none());
        // A server that only knows max_tokens, refusing the newer name.
        let mut b = json!({"max_completion_tokens": 64});
        assert!(adapt_to_refusal(&mut b, &http_400("Unrecognized request argument: max_completion_tokens")));
        assert_eq!(b["max_tokens"], 64);
        let mut b = json!({"max_tokens": 64, "stream_options": {}});
        assert!(adapt_to_refusal(&mut b, &http_400("stream_options: Extra inputs are not permitted")));
        assert!(b.get("stream_options").is_none() && b["max_tokens"] == 64);
        // A value refused, not the name: the request is left as it is.
        let mut b = json!({"max_tokens": 64000});
        assert!(!adapt_to_refusal(
            &mut b,
            &http_400("max_tokens is too large: 64000. This model supports at most 16384 completion tokens.")
        ));
        assert_eq!(b["max_tokens"], 64000);
        // Anything else is not a parameter problem.
        let mut b = json!({"max_tokens": 64});
        assert!(!adapt_to_refusal(&mut b, &http_400("The model `x` does not exist")));
        let server_error = ApiError::Http {
            status: 500,
            kind: "server_error".into(),
            message: "max_completion_tokens".into(),
            retry_after: None,
            url: String::new(),
            origin: None,
        };
        assert!(!adapt_to_refusal(&mut b, &server_error));
    }

    #[test]
    fn what_was_refused_is_applied_to_the_next_turn() {
        let before = json!({"max_tokens": 64, "temperature": 0.5, "stream": true});
        let mut after = before.clone();
        assert!(adapt_to_refusal(&mut after, &http_400("Unsupported parameter: 'max_tokens' is not supported with this model. Use 'max_completion_tokens' instead.")));
        let refused = dropped_keys(&before, &after);
        assert_eq!(refused, vec!["max_tokens".to_string()]);
        let mut next = json!({"max_tokens": 128, "temperature": 0.5, "stream": true});
        apply_refused(&mut next, &refused);
        assert_eq!(next, json!({"max_completion_tokens": 128, "temperature": 0.5, "stream": true}));
        let mut next = json!({"max_tokens": 128, "temperature": 0.5});
        apply_refused(&mut next, &["temperature".to_string()]);
        assert_eq!(next, json!({"max_tokens": 128}));
    }

    /// Feed chunks, return the message they make.
    fn assemble(chunks: &[&str]) -> kodact_types::ApiMessage {
        let mut tr = ChunkTranslator::new("m");
        let mut acc = MessageAccumulator::default();
        for c in chunks {
            for ev in tr.push(c).unwrap() {
                acc.push(&ev).unwrap();
            }
        }
        let mut tail = vec![];
        tr.finish_into(&mut tail);
        for ev in tail {
            acc.push(&ev).unwrap();
        }
        acc.finish().unwrap()
    }

    #[test]
    fn tool_calls_end_in_tool_use_even_when_the_provider_says_stop() {
        let m = assemble(&[
            r#"{"id":"c","choices":[{"delta":{"tool_calls":[{"index":0,"id":"a","function":{"name":"Read","arguments":"{\"file_path\":\"x\"}"}}]}}]}"#,
            r#"{"id":"c","choices":[{"delta":{},"finish_reason":"stop"}]}"#,
        ]);
        assert_eq!(m.stop_reason, Some(StopReason::ToolUse));
        // No finish_reason at all, as some streams end: still tool use.
        let m = assemble(&[
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"a","function":{"name":"LS","arguments":"{}"}}]}}]}"#,
        ]);
        assert_eq!(m.stop_reason, Some(StopReason::ToolUse));
        // A cut-off turn stays cut off.
        let m = assemble(&[
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"a","function":{"name":"LS","arguments":"{}"}}]}}]}"#,
            r#"{"choices":[{"delta":{},"finish_reason":"length"}]}"#,
        ]);
        assert_eq!(m.stop_reason, Some(StopReason::MaxTokens));
        // Text alone ends the turn.
        let m = assemble(&[r#"{"choices":[{"delta":{"content":"hi"},"finish_reason":"stop"}]}"#]);
        assert_eq!(m.stop_reason, Some(StopReason::EndTurn));
    }

    #[test]
    fn tool_calls_without_ids_get_distinct_ones_and_object_arguments_are_read() {
        let m = assemble(&[
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"name":"Read","arguments":{"file_path":"a"}}}]}}]}"#,
            r#"{"choices":[{"delta":{"tool_calls":[{"index":1,"id":"","function":{"name":"Read","arguments":{"file_path":"b"}}}]}}]}"#,
            r#"{"choices":[{"delta":{},"finish_reason":"tool_calls"}]}"#,
        ]);
        let calls: Vec<(String, Value)> = m
            .content
            .iter()
            .filter_map(|b| match b {
                ContentBlock::ToolUse { id, input, .. } => Some((id.clone(), input.clone())),
                _ => None,
            })
            .collect();
        assert_eq!(calls.len(), 2);
        assert_ne!(calls[0].0, calls[1].0, "{calls:?}");
        assert!(calls.iter().all(|(id, _)| !id.is_empty()));
        assert_eq!(calls[0].1, json!({"file_path": "a"}));
        assert_eq!(calls[1].1, json!({"file_path": "b"}));
    }

    #[test]
    fn a_whole_completion_reads_as_a_stream_would() {
        let body = json!({
            "id": "cmpl", "object": "chat.completion",
            "choices": [{"index": 0, "finish_reason": "tool_calls", "message": {
                "role": "assistant", "content": "Let me look.", "reasoning_content": "Check the file.",
                "tool_calls": [
                    {"id": "t1", "type": "function", "function": {"name": "Read", "arguments": "{\"file_path\":\"a\"}"}},
                    {"id": "t2", "type": "function", "function": {"name": "Read", "arguments": "{\"file_path\":\"b\"}"}}
                ]}}],
            "usage": {"prompt_tokens": 9, "completion_tokens": 5}
        });
        let mut tr = ChunkTranslator::new("m");
        let mut acc = MessageAccumulator::default();
        for ev in tr.push_completion(&body).unwrap() {
            acc.push(&ev).unwrap();
        }
        let m = acc.finish().unwrap();
        assert_eq!(m.stop_reason, Some(StopReason::ToolUse));
        assert_eq!(m.usage.input_tokens, 9);
        let tools = m.content.iter().filter(|b| matches!(b, ContentBlock::ToolUse { .. })).count();
        assert_eq!(tools, 2, "{:?}", m.content);
        assert!(m.content.iter().any(|b| matches!(b, ContentBlock::Text { text, .. } if text == "Let me look.")));
        assert!(m.content.iter().any(|b| matches!(b, ContentBlock::Thinking { .. })));
        // An error answered whole is an error.
        let mut tr = ChunkTranslator::new("m");
        assert!(tr.push_completion(&json!({"error": {"message": "rate limited"}})).is_err());
    }

    #[test]
    fn translates_tool_call_chunks() {
        let mut tr = ChunkTranslator::new("local");
        let mut events = vec![];
        for chunk in [
            r#"{"id":"c1","choices":[{"delta":{"content":"Let me look."}}]}"#,
            r#"{"id":"c1","choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_a","function":{"name":"Read","arguments":"{\"file_"}}]}}]}"#,
            r#"{"id":"c1","choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"path\":\"/x\"}"}}]}}]}"#,
            r#"{"id":"c1","choices":[{"delta":{},"finish_reason":"tool_calls"}]}"#,
            r#"{"id":"c1","choices":[],"usage":{"prompt_tokens":11,"completion_tokens":4}}"#,
            "[DONE]",
        ] {
            events.extend(tr.push(chunk).unwrap());
        }
        let mut acc = MessageAccumulator::new();
        for e in &events {
            acc.push(e).unwrap();
        }
        let m = acc.finish().unwrap();
        assert_eq!(m.to_message().text(), "Let me look.");
        assert_eq!(m.stop_reason, Some(StopReason::ToolUse));
        let (id, name, input) =
            m.to_message().tool_uses().map(|(a, b, c)| (a.to_string(), b.to_string(), c.clone())).next().unwrap();
        assert_eq!((id.as_str(), name.as_str()), ("call_a", "Read"));
        assert_eq!(input["file_path"], "/x");
        assert_eq!(m.usage.input_tokens, 11);
    }

    #[test]
    fn hidden_reasoning_is_counted_apart() {
        // A gateway that reasons without sending the reasoning still counts it in completion_tokens.
        let mut tr = ChunkTranslator::new("local");
        let mut events = vec![];
        for chunk in [
            r#"{"id":"c1","choices":[{"delta":{"content":"Hi."}}]}"#,
            r#"{"id":"c1","choices":[{"delta":{},"finish_reason":"stop"}]}"#,
            r#"{"id":"c1","choices":[],"usage":{"prompt_tokens":9000,"completion_tokens":1200,
                "completion_tokens_details":{"reasoning_tokens":1190}}}"#,
            "[DONE]",
        ] {
            events.extend(tr.push(chunk).unwrap());
        }
        let mut acc = MessageAccumulator::new();
        for e in &events {
            acc.push(e).unwrap();
        }
        let m = acc.finish().unwrap();
        assert_eq!(m.usage.output_tokens, 1200, "billed output keeps the reasoning");
        assert_eq!(m.usage.reasoning_output_tokens, 1190);
    }

    #[test]
    fn request_translation_splits_tool_results() {
        let req = MessagesRequest {
            model: "m".into(),
            max_tokens: 100,
            messages: vec![
                Message::user_text("hi"),
                Message::assistant(vec![ContentBlock::ToolUse {
                    id: "t1".into(),
                    name: "Bash".into(),
                    input: json!({"command":"ls"}),
                    cache_control: None,
                    provider: None,
                }]),
                Message::user(vec![ContentBlock::tool_result("t1", "a\nb", false)]),
            ],
            system: vec![SystemBlock::text("sys")],
            tools: vec![ToolSpec {
                name: "Bash".into(),
                description: "run".into(),
                input_schema: json!({"type":"object"}),
                kind: None,
                extra: Default::default(),
                cache_control: None,
            }],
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
        let body = to_chat_request(&req);
        let msgs = body["messages"].as_array().unwrap();
        assert_eq!(msgs[0]["role"], "system");
        assert_eq!(msgs[2]["tool_calls"][0]["function"]["name"], "Bash");
        assert_eq!(msgs[3]["role"], "tool");
        assert_eq!(body["tools"][0]["function"]["name"], "Bash");
    }

    /// A gateway in front of a reasoning model: it turns `max_completion_tokens`
    /// into `max_tokens`, which the model refuses. Answers with a whole JSON
    /// completion. Returns its address and the bodies it was sent.
    async fn rewriting_gateway() -> (String, std::sync::Arc<std::sync::Mutex<Vec<Value>>>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let log = seen.clone();
        tokio::spawn(async move {
            loop {
                let (mut sock, _) = listener.accept().await.unwrap();
                let mut buf = Vec::new();
                let body = loop {
                    let mut chunk = [0u8; 4096];
                    let n = sock.read(&mut chunk).await.unwrap();
                    buf.extend_from_slice(&chunk[..n]);
                    let text = String::from_utf8_lossy(&buf).to_string();
                    if let Some(end) = text.find("\r\n\r\n") {
                        let len: usize = text[..end]
                            .lines()
                            .find_map(|l| {
                                l.to_ascii_lowercase()
                                    .strip_prefix("content-length:")
                                    .map(|v| v.trim().parse().unwrap())
                            })
                            .unwrap_or(0);
                        if buf.len() >= end + 4 + len {
                            break serde_json::from_slice::<Value>(&buf[end + 4..end + 4 + len]).unwrap();
                        }
                    }
                };
                log.lock().unwrap().push(body.clone());
                let mut up = body;
                if let Some(v) = up.as_object_mut().unwrap().remove("max_completion_tokens") {
                    up["max_tokens"] = v;
                }
                let (status, reply) = if up.get("max_tokens").is_some() {
                    (
                        "400 Bad Request",
                        json!({"error": {"message": "Unsupported parameter: 'max_tokens' is not supported with this model. Use 'max_completion_tokens' instead.", "type": "invalid_request_error"}}),
                    )
                } else {
                    (
                        "200 OK",
                        json!({"id": "x", "choices": [{"message": {"role": "assistant", "content": "ok"}, "finish_reason": "stop"}]}),
                    )
                };
                let out = reply.to_string();
                let head = format!("HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n", out.len());
                sock.write_all(head.as_bytes()).await.unwrap();
                sock.write_all(out.as_bytes()).await.unwrap();
            }
        });
        (format!("http://{addr}/v1"), seen)
    }

    /// A gateway in front of DeepSeek V4.1 on vLLM, as one answered on 2026-11-11: named levels
    /// low, high, xhigh and max at the top level, or a number from 1 to 100 in
    /// `chat_template_kwargs`; anything else refused in its words. Returns its address and the
    /// bodies it was sent.
    async fn level_checking_gateway() -> (String, std::sync::Arc<std::sync::Mutex<Vec<Value>>>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let log = seen.clone();
        tokio::spawn(async move {
            loop {
                let (mut sock, _) = listener.accept().await.unwrap();
                let mut buf = Vec::new();
                let body = loop {
                    let mut chunk = [0u8; 4096];
                    let n = sock.read(&mut chunk).await.unwrap();
                    buf.extend_from_slice(&chunk[..n]);
                    let text = String::from_utf8_lossy(&buf).to_string();
                    if let Some(end) = text.find("\r\n\r\n") {
                        let len: usize = text[..end]
                            .lines()
                            .find_map(|l| {
                                l.to_ascii_lowercase()
                                    .strip_prefix("content-length:")
                                    .map(|v| v.trim().parse().unwrap())
                            })
                            .unwrap_or(0);
                        if buf.len() >= end + 4 + len {
                            break serde_json::from_slice::<Value>(&buf[end + 4..end + 4 + len]).unwrap();
                        }
                    }
                };
                log.lock().unwrap().push(body.clone());
                let named = body.get("reasoning_effort").and_then(Value::as_str);
                let number = body.pointer("/chat_template_kwargs/reasoning_effort").and_then(Value::as_i64);
                let ok = match (named, number) {
                    (Some(n), None) => ["low", "high", "xhigh", "max"].contains(&n),
                    (None, Some(v)) => (1..=100).contains(&v),
                    (None, None) => true,
                    _ => false,
                };
                let (status, reply) = if ok {
                    (
                        "200 OK",
                        json!({"id": "x", "choices": [{"message": {"role": "assistant", "content": "ok"}, "finish_reason": "stop"}]}),
                    )
                } else {
                    let inner = json!({"error": {"message": "DeepSeek V4.1 reasoning_effort must be low, high, xhigh, max, or an integer within [1, 100] in chat_template_kwargs", "type": "BadRequestError"}});
                    (
                        "400 Bad Request",
                        json!({"detail": format!("litellm.BadRequestError: Hosted_vllmException - {inner}")}),
                    )
                };
                let out = reply.to_string();
                let head = format!("HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n", out.len());
                sock.write_all(head.as_bytes()).await.unwrap();
                sock.write_all(out.as_bytes()).await.unwrap();
            }
        });
        (format!("http://{addr}/v1"), seen)
    }

    /// `--effort medium` on DeepSeek V4.1 was refused and then dropped: the model reasoned at
    /// its default. The refusal lists what it takes: medium goes as the middle of its 1..100
    /// scale, remembered for the model, so the next request is right the first time; `xhigh`
    /// goes as `xhigh` once the endpoint said it takes it.
    #[tokio::test]
    async fn a_refused_level_is_sent_as_the_closest_one_the_endpoint_takes() {
        use futures::StreamExt;
        let (base_url, seen) = level_checking_gateway().await;
        let provider = OpenAiProvider::new(OpenAiConfig {
            base_url,
            api_key: None,
            auth_header: None,
            extra_headers: vec![],
            max_retries: 0,
            timeout: Duration::from_secs(10),
            url_from: None,
            key_helper: None,
        })
        .unwrap();
        let req = |effort: &str| MessagesRequest {
            model: "quick-thinking".into(),
            max_tokens: 1000,
            messages: vec![Message::user_text("hi")],
            system: vec![],
            tools: vec![],
            tool_choice: None,
            thinking: None,
            temperature: None,
            metadata: None,
            output_config: Some(json!({"effort": effort})),
            speed: None,
            stream: true,
            betas: vec![],
            carry_reasoning: false,
        };
        for effort in ["medium", "medium", "xhigh"] {
            let mut events = provider.stream(req(effort), CancellationToken::new()).await.unwrap();
            let mut acc = MessageAccumulator::default();
            while let Some(ev) = events.next().await {
                acc.push(&ev.unwrap()).unwrap();
            }
            assert_eq!(acc.finish().unwrap().content.iter().filter_map(|b| b.as_text()).collect::<String>(), "ok");
        }
        let levels: Vec<Value> = seen.lock().unwrap().iter().map(|b| crate::effort_levels::sent(b).unwrap()).collect();
        assert_eq!(
            levels,
            [json!("medium"), json!(51), json!(51), json!("xhigh")],
            "refused once, then the middle of the scale; then right the first time"
        );
        assert!(
            seen.lock().unwrap()[1].get("reasoning_effort").is_none(),
            "the number goes in the template kwargs only"
        );
    }

    #[tokio::test]
    async fn a_gateway_that_refuses_both_length_names_gets_neither() {
        use futures::StreamExt;
        let (base_url, seen) = rewriting_gateway().await;
        let provider = OpenAiProvider::new(OpenAiConfig {
            base_url,
            api_key: None,
            auth_header: None,
            extra_headers: vec![],
            max_retries: 0,
            timeout: Duration::from_secs(10),
            url_from: None,
            key_helper: None,
        })
        .unwrap();
        let req = || MessagesRequest {
            model: "vllm/house-reasoner".into(),
            max_tokens: 1000,
            messages: vec![Message::user_text("hi")],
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
        };
        for _ in 0..2 {
            let mut events = provider.stream(req(), CancellationToken::new()).await.unwrap();
            let mut acc = MessageAccumulator::default();
            while let Some(ev) = events.next().await {
                acc.push(&ev.unwrap()).unwrap();
            }
            assert_eq!(acc.finish().unwrap().content.iter().filter_map(|b| b.as_text()).collect::<String>(), "ok");
        }
        let lengths: Vec<_> = seen
            .lock()
            .unwrap()
            .iter()
            .map(|b| LENGTH_KEYS.iter().filter(|k| b.get(**k).is_some()).copied().collect::<Vec<_>>())
            .collect();
        // Turn one: max_tokens refused, the swap refused too, then no limit.
        // Turn two goes straight to no limit.
        assert_eq!(lengths, vec![vec!["max_tokens"], vec!["max_completion_tokens"], vec![], vec![]]);
    }

    #[test]
    fn both_length_names_refused_means_no_limit_is_sent() {
        let mut b = json!({"max_tokens": 64, "stream": true});
        apply_refused(&mut b, &["max_tokens".into(), "max_completion_tokens".into()]);
        assert_eq!(b, json!({"stream": true}));
    }

    /// The engine sizes the next request by `resends_reasoning` (and its own `carryReasoning`), so
    /// it must say what the request writer does on its own with an earlier reply's reasoning; a
    /// request that carries it sends it to any model.
    #[test]
    fn resends_reasoning_says_what_a_request_sends_on_its_own() {
        let provider = OpenAiProvider::new(OpenAiConfig {
            base_url: "http://127.0.0.1:9/v1".into(),
            api_key: None,
            auth_header: None,
            extra_headers: vec![],
            max_retries: 0,
            timeout: Duration::from_secs(1),
            url_from: None,
            key_helper: None,
        })
        .unwrap();
        for model in ["quick-thinking", "deepseek-reasoner", "gemini-2.5-pro"] {
            let req = MessagesRequest {
                model: model.into(),
                max_tokens: 1000,
                messages: vec![
                    Message::user_text("hi"),
                    Message::assistant(vec![
                        ContentBlock::Thinking { thinking: "the reasoning so far".into(), signature: String::new() },
                        ContentBlock::text("ok"),
                    ]),
                    Message::user_text("go on"),
                ],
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
            };
            let carried = to_chat_request(&req).to_string().contains("the reasoning so far");
            assert_eq!(carried, provider.resends_reasoning(model), "{model}");
            let carrying = MessagesRequest { carry_reasoning: true, ..req };
            assert!(to_chat_request(&carrying).to_string().contains("the reasoning so far"), "{model}");
        }
        assert!(!provider.resends_reasoning("quick-thinking") && provider.resends_reasoning("gemini-2.5-pro"));
    }
}

/// Gemini (through Google's OpenAI-compatible endpoint) and gateways such as
/// OmniRoute: what they attach to a turn comes back exactly as they sent it.
#[cfg(test)]
mod gemini_tests {
    use super::*;
    use crate::MessageAccumulator;
    use kodact_types::{ApiMessage, ToolSpec};

    fn turn(model: &str, names: ToolNames, chunks: &[&str]) -> ApiMessage {
        let mut tr = ChunkTranslator::new(model).with_tool_names(names);
        let mut acc = MessageAccumulator::new();
        for c in chunks {
            for e in tr.push(c).unwrap() {
                acc.push(&e).unwrap();
            }
        }
        let mut end = vec![];
        tr.finish_into(&mut end);
        for e in &end {
            acc.push(e).unwrap();
        }
        acc.finish().unwrap()
    }

    #[test]
    fn a_call_gemini_3_never_signed_gets_the_placeholder() {
        let call = |id: &str| ContentBlock::ToolUse {
            id: id.into(),
            name: "Read".into(),
            input: json!({}),
            cache_control: None,
            provider: None,
        };
        let history = vec![
            Message::user(vec![ContentBlock::text("go")]),
            Message { role: Role::Assistant, content: vec![call("a"), call("b")] },
        ];
        let body = to_chat_request(&request("gemini-3-flash-preview", history.clone(), vec![], None));
        let calls = &body["messages"][1]["tool_calls"];
        assert_eq!(calls[0]["extra_content"]["google"]["thought_signature"], crate::gemini::PLACEHOLDER_SIGNATURE);
        assert!(calls[1].get("extra_content").is_none());
        let body = to_chat_request(&request("gpt-5", history, vec![], None));
        assert!(body["messages"][1]["tool_calls"][0].get("extra_content").is_none());
    }

    #[test]
    fn a_failed_tool_result_says_error_once() {
        let call = |id: &str| ContentBlock::ToolUse {
            id: id.into(),
            name: "Frob".into(),
            input: json!({}),
            cache_control: None,
            provider: None,
        };
        let req = request(
            "m",
            vec![
                Message::user_text("hi"),
                Message::assistant(vec![call("t1"), call("t2")]),
                Message::user(vec![
                    ContentBlock::tool_result("t1", "Error: No such tool available: Frob", true),
                    ContentBlock::tool_result("t2", "file not found", true),
                ]),
            ],
            vec![],
            None,
        );
        let body = to_chat_request(&req);
        let sent: Vec<&str> = body["messages"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|m| m["role"] == "tool")
            .map(|m| m["content"].as_str().unwrap())
            .collect();
        assert_eq!(sent, ["Error: No such tool available: Frob", "Error: file not found"]);
    }

    fn request(model: &str, messages: Vec<Message>, tools: Vec<ToolSpec>, effort: Option<&str>) -> MessagesRequest {
        MessagesRequest {
            model: model.into(),
            max_tokens: 1000,
            messages,
            system: vec![],
            tools,
            tool_choice: None,
            thinking: None,
            temperature: None,
            metadata: None,
            output_config: effort.map(|e| json!({"effort": e})),
            speed: None,
            stream: true,
            betas: vec![],
            carry_reasoning: false,
        }
    }

    /// What `tool_choice` becomes on a chat-completions endpoint. `none` takes the tools out of
    /// the request: an endpoint that ignores the field (vLLM, llama.cpp, several gateways) would
    /// otherwise still offer them, and the compaction summary is where that costs most.
    #[test]
    fn a_request_that_may_call_nothing_carries_no_tools() {
        let tools = vec![tool("Bash", json!({"type": "object"}))];
        let mut req = request("m", vec![Message::user(vec![ContentBlock::text("hi")])], tools, None);
        req.tool_choice = Some(json!({"type": "none"}));
        let body = to_chat_request(&req);
        assert!(body.get("tools").is_none(), "{body}");
        assert!(body.get("tool_choice").is_none(), "nothing is left asking about tools: {body}");

        req.tool_choice = Some(json!({"type": "auto"}));
        assert_eq!(to_chat_request(&req)["tool_choice"], json!("auto"));
        req.tool_choice = Some(json!({"type": "any"}));
        assert_eq!(to_chat_request(&req)["tool_choice"], json!("required"));
        req.tool_choice = Some(json!({"type": "tool", "name": "Bash"}));
        assert_eq!(
            to_chat_request(&req)["tool_choice"],
            json!({"type": "function", "function": {"name": "Bash"}}),
            "the Messages API's shape is translated, not passed on"
        );
        req.tool_choice = Some(json!("required"));
        assert_eq!(to_chat_request(&req)["tool_choice"], json!("required"), "a string shape goes as it is");
        req.tool_choice = None;
        let body = to_chat_request(&req);
        assert!(
            body["tools"].as_array().is_some_and(|t| t.len() == 1) && body.get("tool_choice").is_none(),
            "with no choice set, the endpoint's own default stands: {body}"
        );
    }

    fn tool(name: &str, schema: Value) -> ToolSpec {
        serde_json::from_value(json!({"name": name, "description": "d", "input_schema": schema})).unwrap()
    }

    /// The history after a tool-call turn: the user's prompt, the turn, its results.
    fn after(turn: &ApiMessage) -> Vec<Message> {
        let results: Vec<ContentBlock> = turn
            .to_message()
            .tool_uses()
            .map(|(id, _, _)| ContentBlock::ToolResult {
                tool_use_id: id.to_string(),
                content: ToolResultContent::Text("ok".into()),
                is_error: None,
                cache_control: None,
            })
            .collect();
        vec![Message::user_text("go"), turn.to_message(), Message::user(results)]
    }

    #[test]
    fn google_s_signatures_go_back_on_the_calls_they_came_with() {
        // Parallel calls: only the first carries a signature; the second comes at the same index with its own id.
        let t = turn(
            "gemini-3.1-pro-preview",
            ToolNames::default(),
            &[
                r#"{"id":"c","choices":[{"delta":{"role":"assistant","tool_calls":[{"index":0,"id":"call_a","type":"function","function":{"name":"Read","arguments":"{\"file_path\":\"/a\"}"},"extra_content":{"google":{"thought_signature":"U0lHX0E="}}}]}}]}"#,
                r#"{"id":"c","choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_b","type":"function","function":{"name":"Read","arguments":"{\"file_path\":\"/b\"}"}}]}}]}"#,
                r#"{"id":"c","choices":[{"delta":{},"finish_reason":"tool_calls"}]}"#,
                "[DONE]",
            ],
        );
        let calls: Vec<(String, Value)> =
            t.to_message().tool_uses().map(|(id, _, input)| (id.to_string(), input.clone())).collect();
        assert_eq!(
            calls,
            [("call_a".into(), json!({"file_path": "/a"})), ("call_b".into(), json!({"file_path": "/b"}))]
        );
        let body = to_chat_request(&request("gemini-3.1-pro-preview", after(&t), vec![tool("Read", json!({}))], None));
        let msgs = body["messages"].as_array().unwrap();
        let sent = &msgs[1]["tool_calls"];
        // Ids exactly as issued; the signature back on its own call, unchanged; none invented for the other.
        assert_eq!((sent[0]["id"].as_str(), sent[1]["id"].as_str()), (Some("call_a"), Some("call_b")));
        assert_eq!(sent[0]["extra_content"], json!({"google": {"thought_signature": "U0lHX0E="}}));
        assert!(sent[1].get("extra_content").is_none());
        // Results name their call.
        assert_eq!((msgs[2]["name"].as_str(), msgs[3]["name"].as_str()), (Some("Read"), Some("Read")));
    }

    #[test]
    fn a_gateway_s_message_signature_and_reasoning_go_back_too() {
        // OmniRoute-style: reasoning as `reasoning_content`, a signature on the message, not the call.
        let t = turn(
            "gc/gemini-3-flash",
            ToolNames::default(),
            &[
                r#"{"id":"c","choices":[{"delta":{"reasoning_content":"Look at the file first."}}]}"#,
                r#"{"id":"c","choices":[{"delta":{"thinking_signature":"TVNH"}}]}"#,
                r#"{"id":"c","choices":[{"delta":{"tool_calls":[{"index":0,"id":"toolu_gem_1","function":{"name":"Read","arguments":"{}","thought_signature":"RlNJRw=="}}]}}]}"#,
                r#"{"id":"c","choices":[{"delta":{},"finish_reason":"tool_calls"}]}"#,
            ],
        );
        let body = to_chat_request(&request("gc/gemini-3-flash", after(&t), vec![], None));
        let m = &body["messages"][1];
        assert_eq!(m["reasoning_content"], "Look at the file first.");
        assert_eq!(m["thinking_signature"], "TVNH");
        assert_eq!(m["tool_calls"][0]["id"], "toolu_gem_1");
        assert_eq!(m["tool_calls"][0]["function"]["thought_signature"], "RlNJRw==");
        // Another provider's model: no reasoning sent back.
        let gpt = to_chat_request(&request("gpt-4o", after(&t), vec![], None));
        assert!(gpt["messages"][1].get("reasoning_content").is_none());
        // Unless the engine carries it (`carryReasoning`): DeepSeek's thinking mode asks for the
        // reasoning back during a tool loop, as `reasoning_content`.
        let mut carried = request("deep-thinking", after(&t), vec![], None);
        carried.carry_reasoning = true;
        let body = to_chat_request(&carried);
        assert_eq!(body["messages"][1]["reasoning_content"], "Look at the file first.");
    }

    /// A body that ends with neither a finish reason nor `[DONE]` was cut: said so, so the engine
    /// sends the request again (it retries a "stream ended" error, handing back the reasoning so
    /// far). A finish reason without `[DONE]` is a complete reply; after `[DONE]` nothing is added.
    #[test]
    fn a_stream_cut_before_its_end_is_told_from_one_that_ended() {
        let half = r#"{"choices":[{"delta":{"content":"The answer is"}}]}"#;
        let mut tr = ChunkTranslator::new("m");
        tr.push(half).unwrap();
        let end = tr.end_of_body();
        assert!(matches!(&end[..], [Err(ApiError::Parse(m))] if m.starts_with("stream ended")), "{end:?}");

        let mut tr = ChunkTranslator::new("m");
        tr.push(r#"{"choices":[{"delta":{"content":"42"},"finish_reason":"stop"}]}"#).unwrap();
        let end = tr.end_of_body();
        assert!(end.iter().all(Result::is_ok) && matches!(end.last(), Some(Ok(StreamEvent::MessageStop))), "{end:?}");

        let mut tr = ChunkTranslator::new("m");
        tr.push(half).unwrap();
        assert!(!tr.push("[DONE]").unwrap().is_empty());
        assert!(tr.end_of_body().is_empty());
    }

    #[test]
    fn a_payload_that_is_not_json_is_named_by_its_start() {
        let mut tr = ChunkTranslator::new("m");
        let cut = format!(r#"{{"choices":[{{"delta":{{"content":"{}"#, "x".repeat(5000));
        let e = tr.push(&cut).unwrap_err().to_string();
        assert!(e.starts_with("could not parse API response: EOF while parsing"), "{e}");
        assert!(e.contains(r#"the stream sent {"choices":[{"delta":{"content":"xx"#) && e.ends_with('…'), "{e}");
        assert!(e.len() < 200, "{e}");
    }

    /// A silent reasoner gets longer before its stream counts as dropped, the higher its level.
    #[test]
    fn the_idle_limit_grows_with_the_reasoning_level() {
        let base = Duration::from_secs(300);
        let at = |effort: Option<&str>| {
            let mut r = request("o-model", vec![Message::user_text("hi")], vec![], None);
            r.output_config = effort.map(|e| json!({"effort": e}));
            crate::messages::idle_limit(base, &r).as_secs()
        };
        assert_eq!(
            [at(None), at(Some("medium")), at(Some("high")), at(Some("xhigh")), at(Some("max"))],
            [300, 300, 600, 900, 1200]
        );
        assert_eq!(crate::messages::client_read_timeout(base).as_secs(), 1200, "the client never cuts first");
    }

    /// An object schema without `properties` (an MCP tool with no arguments, or a nested one) is
    /// sent with `properties: {}`, which LM Studio and others require.
    #[test]
    fn object_schemas_always_have_properties() {
        let t = tool("Ping", json!({"type": "object", "properties": {"opts": {"type": "object"}}}));
        let bare = tool("Clock", json!({"type": "object"}));
        let body = to_chat_request(&request("local-model", vec![Message::user_text("hi")], vec![t, bare], None));
        assert_eq!(body["tools"][0]["function"]["parameters"]["properties"]["opts"]["properties"], json!({}));
        assert_eq!(body["tools"][1]["function"]["parameters"], json!({"type": "object", "properties": {}}));
        // Values are left alone, and a nullable object counts as an object.
        let t = tool(
            "Cfg",
            json!({"type": "object", "properties": {
                "opts": {"type": ["object", "null"], "default": {"type": "object"}},
                "list": {"type": "array", "items": {"type": "object"}}
            }}),
        );
        let body = to_chat_request(&request("local-model", vec![Message::user_text("hi")], vec![t], None));
        let p = &body["tools"][0]["function"]["parameters"]["properties"];
        assert_eq!(p["opts"]["properties"], json!({}));
        assert_eq!(p["opts"]["default"], json!({"type": "object"}), "a default value isn't a schema");
        assert_eq!(p["list"]["items"]["properties"], json!({}));
    }

    /// What DeepSeek's API validates: an assistant message carries content or tool calls (a reply
    /// that was all reasoning goes with `content: ""`, not null), and with reasoning carried every
    /// tool-call message carries `reasoning_content`, a blank where the step reasoned nothing.
    #[test]
    fn assistant_messages_pass_strict_validators() {
        let call = ContentBlock::ToolUse {
            id: "t1".into(),
            name: "Bash".into(),
            input: json!({"command": "ls"}),
            cache_control: None,
            provider: None,
        };
        let thought = ContentBlock::Thinking { thinking: "still working it out".into(), signature: String::new() };
        let messages = vec![
            Message::user_text("go"),
            Message::assistant(vec![thought]),
            Message::user_text("act now"),
            Message::assistant(vec![call]),
            Message::user(vec![ContentBlock::tool_result("t1", "a.c", false)]),
        ];
        for carry in [false, true] {
            let req =
                MessagesRequest { carry_reasoning: carry, ..request("deep-thinking", messages.clone(), vec![], None) };
            let body = to_chat_request(&req);
            let sent = body["messages"].as_array().unwrap();
            assert_eq!(sent[1]["content"], "", "carry {carry}: {sent:?}");
            assert_eq!(sent[1].get("reasoning_content").is_some(), carry);
            assert_eq!(sent[3]["content"], Value::Null, "a call's message keeps null content");
            assert_eq!(sent[3].get("reasoning_content"), carry.then(|| json!(" ")).as_ref(), "carry {carry}");
            // The plain reply asking "act now" isn't an assistant message; the user's is untouched.
            assert!(sent[2].get("reasoning_content").is_none());
        }
        // A text reply whose reasoning is gone (none given, or left out after a model switch):
        // with reasoning carried, a blank too, as DeepSeek asks for every earlier turn.
        let req = MessagesRequest {
            carry_reasoning: true,
            ..request(
                "deep-thinking",
                vec![
                    Message::user_text("hi"),
                    Message::assistant(vec![ContentBlock::text("hello")]),
                    Message::user_text("go"),
                ],
                vec![],
                None,
            )
        };
        assert_eq!(to_chat_request(&req)["messages"][1]["reasoning_content"], " ");
    }

    /// Carried reasoning stays in the tool loop: KodAct's reminders that come with tool results go
    /// in the last result, not in a user message, where a template that keeps reasoning only
    /// after the person's last message would drop it. The person's own words stay theirs.
    #[test]
    fn with_carried_reasoning_reminders_stay_in_the_tool_loop() {
        let call = |id: &str| ContentBlock::ToolUse {
            id: id.into(),
            name: "Bash".into(),
            input: json!({"command": "ls"}),
            cache_control: None,
            provider: None,
        };
        let messages = |extra: &str| {
            vec![
                Message::user_text("fix it"),
                Message::assistant(vec![
                    ContentBlock::Thinking { thinking: "h0, h1, h10 sort first".into(), signature: String::new() },
                    call("t1"),
                    call("t2"),
                ]),
                Message::user(vec![
                    ContentBlock::tool_result("t1", "a.c", false),
                    ContentBlock::tool_result("t2", "/app", false),
                    ContentBlock::text(extra),
                ]),
            ]
        };
        let reminder = "<system-reminder>\nThe clock: 10m used.\n</system-reminder>";
        let carrying = |extra: &str| MessagesRequest {
            carry_reasoning: true,
            ..request("deep-thinking", messages(extra), vec![], None)
        };
        let body = to_chat_request(&carrying(reminder));
        let sent = body["messages"].as_array().unwrap();
        assert_eq!(sent.len(), 4, "{sent:?}");
        assert_eq!(sent[1]["reasoning_content"], "h0, h1, h10 sort first");
        assert_eq!((&sent[2]["role"], &sent[2]["content"]), (&json!("tool"), &json!("a.c")));
        assert_eq!((&sent[3]["role"], &sent[3]["content"]), (&json!("tool"), &json!(format!("/app\n\n{reminder}"))));
        // Not carried: a user message after the results, as before.
        let plain = to_chat_request(&request("deep-thinking", messages(reminder), vec![], None));
        assert_eq!(plain["messages"].as_array().unwrap().last().unwrap()["role"], "user");
        // The person's words: a user message, carried or not.
        let theirs = to_chat_request(&carrying("also rename it"));
        let last = theirs["messages"].as_array().unwrap().last().unwrap().clone();
        assert_eq!((&last["role"], &last["content"][0]["text"]), (&json!("user"), &json!("also rename it")));
    }

    #[test]
    fn gemini_gets_names_schemas_and_effort_it_takes() {
        let long = "mcp__github-enterprise-server__list_pull_request_review_comments_for_repository";
        let tools = vec![
            tool(
                long,
                json!({"type": "object", "properties": {"n": {"type": ["integer", "null"]}}, "additionalProperties": false}),
            ),
            tool("Ping", json!({"type": "object", "properties": {}})),
        ];
        let req = request("gemini-3-flash", vec![Message::user_text("hi")], tools, Some("max"));
        let body = to_chat_request(&req);
        let sent = body["tools"][0]["function"]["name"].as_str().unwrap().to_string();
        assert!(sent.len() <= 64 && sent != long, "{sent}");
        assert_eq!(
            body["tools"][0]["function"]["parameters"],
            json!({"type": "object", "properties": {"n": {"type": "integer", "nullable": true}}})
        );
        assert!(body["tools"][1]["function"].get("parameters").is_none(), "no arguments: no schema");
        assert_eq!(body["reasoning_effort"], "high");
        assert!(body.get("temperature").is_none());
        // The model calls the alias; KodAct sees the tool's own name.
        let chunk = format!(
            r#"{{"id":"c","choices":[{{"delta":{{"tool_calls":[{{"index":0,"id":"c1","function":{{"name":"{sent}","arguments":"{{}}"}}}}]}},"finish_reason":"tool_calls"}}]}}"#
        );
        let t = turn("gemini-3-flash", tool_names(&req), &[&chunk]);
        assert_eq!(t.to_message().tool_uses().next().unwrap().1, long);
        // Not Gemini: schemas and names as they are, the effort as OpenAI's level.
        let other = to_chat_request(&request("gpt-4o", vec![Message::user_text("hi")], req.tools.clone(), Some("max")));
        assert_eq!(other["tools"][0]["function"]["name"], long);
        assert_eq!(other["reasoning_effort"], "high");
    }

    #[test]
    fn every_model_gets_the_reasoning_level_asked_for() {
        let sent = |model: &str, effort: Option<&str>| {
            to_chat_request(&request(model, vec![Message::user_text("hi")], vec![], effort))
                .get("reasoning_effort")
                .cloned()
        };
        for (effort, level) in
            [("low", "low"), ("medium", "medium"), ("high", "high"), ("xhigh", "high"), ("max", "high")]
        {
            assert_eq!(sent("deep-thinking", Some(effort)), Some(json!(level)), "{effort}");
        }
        assert_eq!(sent("gpt-5", Some("low")), Some(json!("low")));
        assert_eq!(sent("deep-thinking", None), None, "none asked: none sent");
        // An endpoint that refuses it gets the request again without it.
        let mut b = to_chat_request(&request("deep-thinking", vec![Message::user_text("hi")], vec![], Some("medium")));
        let refused = ApiError::Http {
            status: 400,
            kind: "invalid_request_error".into(),
            message: "Unrecognized request argument supplied: reasoning_effort".into(),
            retry_after: None,
            url: String::new(),
            origin: None,
        };
        assert!(adapt_to_refusal(&mut b, &refused));
        assert!(b.get("reasoning_effort").is_none());
    }

    #[test]
    fn thoughts_in_content_tags_become_thinking() {
        let t = turn(
            "gemini-2.5-pro",
            ToolNames::default(),
            &[
                r#"{"id":"c","choices":[{"delta":{"content":"<thou"}}]}"#,
                r#"{"id":"c","choices":[{"delta":{"content":"ght>Plan it.</th"}}]}"#,
                r#"{"id":"c","choices":[{"delta":{"content":"ought>The answer is 4 <"}}]}"#,
                r#"{"id":"c","choices":[{"delta":{"content":"3"}}]}"#,
                r#"{"id":"c","choices":[{"delta":{},"finish_reason":"stop"}]}"#,
            ],
        );
        assert_eq!(
            t.content,
            vec![
                ContentBlock::Thinking { thinking: "Plan it.".into(), signature: String::new() },
                ContentBlock::text("The answer is 4 <3"),
            ]
        );
        // Others' content is left as it is.
        let o = turn(
            "gpt-4o",
            ToolNames::default(),
            &[r#"{"id":"c","choices":[{"delta":{"content":"<thought>x</thought>"},"finish_reason":"stop"}]}"#],
        );
        assert_eq!(o.to_message().text(), "<thought>x</thought>");
    }
}
