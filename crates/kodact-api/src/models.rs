//! Known models: aliases, limits, pricing and how each takes thinking.

/// How a model accepts the `thinking` parameter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThinkingStyle {
    /// Thinking is always on; omit the parameter (or send adaptive). Depth via effort.
    AlwaysOn,
    /// Adaptive thinking; may be switched off (`disabled`, or `between_tools`).
    Adaptive { off: OffMode },
    /// Legacy `{type: "enabled", budget_tokens}`.
    Budget,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OffMode {
    Disabled,
    BetweenTools,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ModelInfo {
    pub id: &'static str,
    pub display_name: &'static str,
    pub context_window: u64,
    pub max_output: u32,
    /// USD per million tokens.
    pub input_price: f64,
    pub output_price: f64,
    pub cache_read_price: f64,
    pub thinking: ThinkingStyle,
    /// Effort levels accepted in `output_config.effort`; empty = unsupported.
    pub effort_levels: &'static [&'static str],
    pub default_effort: Option<&'static str>,
    pub supports_fast_mode: bool,
}

impl ModelInfo {
    /// Prompt-cache write price (5-minute TTL): 1.25x input.
    pub fn cache_write_price(&self) -> f64 {
        self.input_price * 1.25
    }

    pub fn supports_effort(&self) -> bool {
        !self.effort_levels.is_empty()
    }

    /// Cost in USD of a request's usage.
    pub fn cost(&self, u: &kodact_types::Usage) -> f64 {
        (u.input_tokens as f64 * self.input_price
            + u.output_tokens as f64 * self.output_price
            + u.cache_read_input_tokens as f64 * self.cache_read_price
            + u.cache_creation_input_tokens as f64 * self.cache_write_price())
            / 1_000_000.0
    }
}

const ALL_EFFORT: &[&str] = &["low", "medium", "high", "xhigh", "max"];
const NO_XHIGH: &[&str] = &["low", "medium", "high", "max"];
/// Gemini: KodAct's levels, sent as Gemini's own (`gemini_rules::thinking_level`).
const GEMINI_EFFORT: &[&str] = &["low", "medium", "high", "xhigh", "max"];

/// A Gemini model: always thinking, effort as its thinking level (3 and
/// later) or budget (2.5). List prices for prompts up to 200k tokens.
const fn gemini(id: &'static str, display_name: &'static str, max_output: u32, prices: (f64, f64, f64)) -> ModelInfo {
    ModelInfo {
        id,
        display_name,
        context_window: 1_048_576,
        max_output,
        input_price: prices.0,
        output_price: prices.1,
        cache_read_price: prices.2,
        thinking: ThinkingStyle::AlwaysOn,
        effort_levels: GEMINI_EFFORT,
        default_effort: Some("high"),
        supports_fast_mode: false,
    }
}

pub const MODELS: &[ModelInfo] = &[
    ModelInfo {
        id: "claude-fable-5-1",
        display_name: "Fable 5.1",
        context_window: 1_000_000,
        max_output: 128_000,
        input_price: 10.0,
        output_price: 50.0,
        cache_read_price: 0.25,
        thinking: ThinkingStyle::AlwaysOn,
        effort_levels: ALL_EFFORT,
        default_effort: Some("high"),
        supports_fast_mode: false,
    },
    ModelInfo {
        id: "claude-fable-5",
        display_name: "Fable 5",
        context_window: 1_000_000,
        max_output: 128_000,
        input_price: 10.0,
        output_price: 50.0,
        cache_read_price: 1.0,
        thinking: ThinkingStyle::AlwaysOn,
        effort_levels: ALL_EFFORT,
        default_effort: Some("high"),
        supports_fast_mode: false,
    },
    ModelInfo {
        id: "claude-opus-5-5",
        display_name: "Opus 5.5",
        context_window: 1_000_000,
        max_output: 128_000,
        input_price: 4.0,
        output_price: 20.0,
        cache_read_price: 0.20,
        thinking: ThinkingStyle::AlwaysOn,
        effort_levels: ALL_EFFORT,
        default_effort: Some("medium"),
        supports_fast_mode: true,
    },
    ModelInfo {
        id: "claude-opus-5",
        display_name: "Opus 5",
        context_window: 1_000_000,
        max_output: 128_000,
        input_price: 5.0,
        output_price: 25.0,
        cache_read_price: 0.50,
        thinking: ThinkingStyle::Adaptive { off: OffMode::Disabled },
        effort_levels: ALL_EFFORT,
        default_effort: Some("high"),
        supports_fast_mode: true,
    },
    ModelInfo {
        id: "claude-opus-4-8",
        display_name: "Opus 4.8",
        context_window: 1_000_000,
        max_output: 128_000,
        input_price: 5.0,
        output_price: 25.0,
        cache_read_price: 0.50,
        thinking: ThinkingStyle::Adaptive { off: OffMode::Disabled },
        effort_levels: ALL_EFFORT,
        default_effort: Some("high"),
        supports_fast_mode: true,
    },
    ModelInfo {
        id: "claude-opus-4-7",
        display_name: "Opus 4.7",
        context_window: 1_000_000,
        max_output: 128_000,
        input_price: 5.0,
        output_price: 25.0,
        cache_read_price: 0.50,
        thinking: ThinkingStyle::Adaptive { off: OffMode::Disabled },
        effort_levels: ALL_EFFORT,
        default_effort: Some("high"),
        supports_fast_mode: false,
    },
    ModelInfo {
        id: "claude-opus-4-6",
        display_name: "Opus 4.6",
        context_window: 1_000_000,
        max_output: 128_000,
        input_price: 5.0,
        output_price: 25.0,
        cache_read_price: 0.50,
        thinking: ThinkingStyle::Adaptive { off: OffMode::Disabled },
        effort_levels: NO_XHIGH,
        default_effort: Some("high"),
        supports_fast_mode: false,
    },
    ModelInfo {
        id: "claude-sonnet-5-5",
        display_name: "Sonnet 5.5",
        context_window: 1_000_000,
        max_output: 128_000,
        input_price: 2.0,
        output_price: 10.0,
        cache_read_price: 0.20,
        thinking: ThinkingStyle::Adaptive { off: OffMode::BetweenTools },
        effort_levels: ALL_EFFORT,
        default_effort: Some("high"),
        supports_fast_mode: false,
    },
    ModelInfo {
        id: "claude-sonnet-5",
        display_name: "Sonnet 5",
        context_window: 1_000_000,
        max_output: 128_000,
        input_price: 2.0,
        output_price: 10.0,
        cache_read_price: 0.20,
        thinking: ThinkingStyle::Adaptive { off: OffMode::Disabled },
        effort_levels: ALL_EFFORT,
        default_effort: Some("high"),
        supports_fast_mode: false,
    },
    ModelInfo {
        id: "claude-sonnet-4-6",
        display_name: "Sonnet 4.6",
        context_window: 1_000_000,
        max_output: 128_000,
        input_price: 3.0,
        output_price: 15.0,
        cache_read_price: 0.30,
        thinking: ThinkingStyle::Adaptive { off: OffMode::Disabled },
        effort_levels: NO_XHIGH,
        default_effort: Some("high"),
        supports_fast_mode: false,
    },
    ModelInfo {
        id: "claude-haiku-4-5",
        display_name: "Haiku 4.5",
        context_window: 200_000,
        max_output: 64_000,
        input_price: 1.0,
        output_price: 5.0,
        cache_read_price: 0.10,
        thinking: ThinkingStyle::Budget,
        effort_levels: &[],
        default_effort: None,
        supports_fast_mode: false,
    },
    // NVIDIA's model card: a 1,048,576-token window; replies up to 65,000 tokens and list prices
    // as an AI gateway states them (Vercel, 2026-12). Thinking is on unless the chat template
    // turns it off (`requestParams`), as for any model KodAct doesn't know.
    ModelInfo {
        id: "nemotron-3-ultra-550b-a55b",
        display_name: "Nemotron 3 Ultra",
        context_window: 1_048_576,
        max_output: 65_000,
        input_price: 0.50,
        output_price: 2.20,
        cache_read_price: 0.50,
        thinking: ThinkingStyle::Adaptive { off: OffMode::Disabled },
        effort_levels: &[],
        default_effort: None,
        supports_fast_mode: false,
    },
    gemini("gemini-3.1-pro", "Gemini 3.1 Pro", 65_536, (2.0, 12.0, 0.20)),
    gemini("gemini-3-pro", "Gemini 3 Pro", 65_536, (2.0, 12.0, 0.20)),
    gemini("gemini-3-flash", "Gemini 3 Flash", 65_536, (0.50, 3.0, 0.05)),
    gemini("gemini-2.5-pro", "Gemini 2.5 Pro", 65_536, (1.25, 10.0, 0.125)),
    gemini("gemini-2.5-flash", "Gemini 2.5 Flash", 65_536, (0.30, 2.50, 0.03)),
    gemini("gemini-2.5-flash-lite", "Gemini 2.5 Flash-Lite", 65_536, (0.10, 0.40, 0.01)),
];

pub const DEFAULT_MODEL: &str = "claude-opus-5-5";
/// Model used for cheap background work (titles, summaries of web pages).
pub const SMALL_FAST_MODEL: &str = "claude-haiku-4-5";

/// Map an alias (`opus`, `sonnet`, `haiku`, `fable`, `default`) to a model id.
/// Unknown names pass through unchanged so new ids work without a release.
/// `name` is one of the shorthands [`resolve_model`] turns into a Claude model id (`sonnet`,
/// `opus`, `haiku`, `best`, `default`...), not a model id itself.
pub fn is_alias(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    let base = lower.strip_suffix("[1m]").unwrap_or(&lower);
    matches!(base, "" | "default" | "opus" | "best" | "sonnet" | "haiku" | "fable" | "opusplan")
}

pub fn resolve_model(name: &str) -> String {
    let n = name.trim();
    let lower = n.to_ascii_lowercase();
    let (base, suffix) = match lower.strip_suffix("[1m]") {
        Some(b) => (b.to_string(), ""),
        None => (lower.clone(), ""),
    };
    let id = match base.as_str() {
        "" | "default" | "opus" | "best" => DEFAULT_MODEL,
        "sonnet" => "claude-sonnet-5-5",
        "haiku" => "claude-haiku-4-5",
        "fable" => "claude-fable-5-1",
        "opusplan" => DEFAULT_MODEL,
        _ => return n.to_string(),
    };
    format!("{id}{suffix}")
}

/// Look up a model by id (or a dated / prefixed variant of one).
pub fn model_info(id: &str) -> Option<&'static ModelInfo> {
    let find = |id: &str| {
        MODELS
            .iter()
            .find(|m| m.id == id)
            .or_else(|| MODELS.iter().filter(|m| id.starts_with(m.id)).max_by_key(|m| m.id.len()))
    };
    // Gateways name a model under its maker (`nvidia/nemotron-3-...`, `google/gemini-...`).
    find(id).or_else(|| id.rsplit_once('/').and_then(|(_, base)| find(base)))
}

/// Limits set for a model from outside the built-in table: the `modelLimits`
/// setting, `KODACT_CONTEXT_WINDOW`, or what the endpoint's model list reports.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Limits {
    pub context_window: Option<u64>,
    pub max_output: Option<u32>,
}

/// Where a model's limits come from (shown by `/model`, `/context` and the startup notice).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LimitsSource {
    /// The built-in model table.
    Known,
    /// Set by the user (`modelLimits`, `KODACT_CONTEXT_WINDOW`).
    Configured,
    /// Reported by the endpoint's model list.
    Listed,
    /// Nothing known: KodAct's guesses.
    Guessed,
}

type LimitMap = std::collections::HashMap<String, (Limits, LimitsSource)>;

fn limit_map() -> &'static std::sync::RwLock<LimitMap> {
    static M: std::sync::OnceLock<std::sync::RwLock<LimitMap>> = std::sync::OnceLock::new();
    M.get_or_init(Default::default)
}

/// The context window assumed for any model without a known one (`KODACT_CONTEXT_WINDOW`).
fn default_window() -> Option<u64> {
    std::env::var("KODACT_CONTEXT_WINDOW").ok().and_then(|v| v.trim().replace('_', "").parse().ok())
}

fn effort_map() -> &'static std::sync::RwLock<std::collections::HashMap<String, &'static [&'static str]>> {
    static M: std::sync::OnceLock<std::sync::RwLock<std::collections::HashMap<String, &'static [&'static str]>>> =
        std::sync::OnceLock::new();
    M.get_or_init(Default::default)
}

/// `levels` as KodAct's own level names, in KodAct's order; `None` when it names none of them.
fn effort_subset<'a>(levels: impl IntoIterator<Item = &'a str>) -> Option<&'static [&'static str]> {
    let wanted: Vec<String> = levels.into_iter().map(|l| l.trim().to_ascii_lowercase()).collect();
    let subset: Vec<&'static str> = ALL_EFFORT.iter().copied().filter(|l| wanted.iter().any(|w| w == l)).collect();
    // One small list per configured model, for the life of the process.
    (!subset.is_empty()).then(|| &*Box::leak(subset.into_boxed_slice()))
}

/// The effort levels the user states for `id`, a model the built-in table doesn't know:
/// `modelLimits.<id>.effortLevels`, else `KODACT_EFFORT_LEVELS` (one list for every such
/// model, as `KODACT_CONTEXT_WINDOW` is one window). Without either, such a model gets no
/// `output_config.effort`, which an endpoint that doesn't take it could refuse.
fn stated_effort_levels(id: &str) -> Option<&'static [&'static str]> {
    if let Some(levels) = effort_map().read().unwrap().get(id) {
        return Some(levels);
    }
    static ENV: std::sync::OnceLock<Option<&'static [&'static str]>> = std::sync::OnceLock::new();
    *ENV.get_or_init(|| std::env::var("KODACT_EFFORT_LEVELS").ok().and_then(|v| effort_subset(v.split(','))))
}

/// Set the effort levels the user configured for `id` (`modelLimits.<id>.effortLevels`).
/// False when the list names none of KodAct's levels.
pub fn configure_effort_levels<'a>(id: &str, levels: impl IntoIterator<Item = &'a str>) -> bool {
    match effort_subset(levels) {
        Some(l) => {
            effort_map().write().unwrap().insert(id.to_string(), l);
            true
        }
        None => false,
    }
}

/// Set limits the user configured for `id` (they win over everything else).
pub fn configure_limits(id: &str, l: Limits) {
    limit_map().write().unwrap().insert(id.to_string(), (l, LimitsSource::Configured));
}

/// Record limits the endpoint states for `id` (its model list, LiteLLM's `/model/info`, a
/// refusal), unless the user set them. Each limit it states replaces the one recorded before;
/// one it doesn't state keeps it, so a reply limit learned from a refusal outlives a later
/// listing that gives only the window.
pub fn listed_limits(id: &str, l: Limits) {
    let mut m = limit_map().write().unwrap();
    match m.get(id) {
        Some((_, LimitsSource::Configured)) => {}
        Some((old, _)) => {
            let merged = Limits {
                context_window: l.context_window.or(old.context_window),
                max_output: l.max_output.or(old.max_output),
            };
            m.insert(id.to_string(), (merged, LimitsSource::Listed));
        }
        None => {
            m.insert(id.to_string(), (l, LimitsSource::Listed));
        }
    }
}

/// The window `id`'s endpoint stated when it refused a request as too long. It counts as the
/// endpoint's own word, like its model list: it wins over `KODACT_CONTEXT_WINDOW`, the table
/// and the guess, never over `modelLimits`. True when it changes the window KodAct uses; it is
/// then kept for the next session on this endpoint ([`crate::learned`]).
pub fn reported_window(id: &str, window: u64) -> bool {
    let before = model_info_or_default(id).context_window;
    let l = Limits { context_window: Some(window), max_output: None };
    listed_limits(id, l);
    let changed = model_info_or_default(id).context_window != before;
    if changed {
        crate::learned::remember(id, l);
    }
    changed
}

/// The most output tokens `id`'s endpoint said a request may ask for, when it refused one that
/// asked for more. Like a listed limit it wins over the table and the guess, never over
/// `modelLimits`. True when it changes the limit KodAct uses; it is then kept for the next
/// session on this endpoint ([`crate::learned`]).
pub fn reported_max_output(id: &str, max_output: u32) -> bool {
    let before = model_info_or_default(id).max_output;
    let l = Limits { context_window: None, max_output: Some(max_output) };
    listed_limits(id, l);
    let changed = model_info_or_default(id).max_output != before;
    if changed {
        crate::learned::remember(id, l);
    }
    changed
}

/// The reply limit someone stated for `id`: the user (`modelLimits`), or its endpoint (its model
/// list, LiteLLM's `/model/info`, a refusal). `None` when only the built-in table or KodAct's
/// guess gives one.
pub fn stated_max_output(id: &str) -> Option<u32> {
    limit_map().read().unwrap().get(id).and_then(|(l, _)| l.max_output)
}

/// Nothing about `id` itself gives its window yet: it is in no table, the user set no
/// window for it, and its endpoint has stated none. Until the endpoint's model list says
/// otherwise, its window is `KODACT_CONTEXT_WINDOW` or the 1,000,000-token guess. A reply limit
/// alone doesn't count: it says nothing about the window.
pub fn window_unknown(id: &str) -> bool {
    model_info(id).is_none() && !limit_map().read().unwrap().get(id).is_some_and(|(l, _)| l.context_window.is_some())
}

/// Where `id`'s window comes from.
pub fn limits_source(id: &str) -> LimitsSource {
    if let Some((l, src)) = limit_map().read().unwrap().get(id) {
        if l.context_window.is_some() {
            return *src;
        }
    }
    if model_info(id).is_some() {
        LimitsSource::Known
    } else if default_window().is_some() {
        LimitsSource::Configured
    } else {
        LimitsSource::Guessed
    }
}

/// Info for a model, falling back to conservative defaults for unknown ids;
/// configured or listed limits win over both.
pub fn model_info_or_default(id: &str) -> ModelInfo {
    info_with_fallback_window(id, default_window())
}

/// [`model_info_or_default`], with `KODACT_CONTEXT_WINDOW` given as `fallback`. A window
/// that belongs to the model wins, in this order: the `modelLimits` setting for it, the
/// window its endpoint lists for it, the built-in table. `fallback`, one value for every
/// model, only fills in for a model with none of these, before the 1,000,000-token guess:
/// set for a small model, it never shrinks a large one whose endpoint reports its window.
fn info_with_fallback_window(id: &str, fallback: Option<u64>) -> ModelInfo {
    let mut info = base_info(id);
    if model_info(id).is_none() {
        if let Some(w) = fallback {
            info.context_window = w;
        }
        // The table knows its models' levels; for any other, only what the user states.
        if let Some(levels) = stated_effort_levels(id) {
            info.effort_levels = levels;
        }
    }
    let mut reply_stated = false;
    if let Some((l, src)) = limit_map().read().unwrap().get(id) {
        if let Some(w) = l.context_window {
            info.context_window = w;
        }
        if let Some(o) = l.max_output {
            // The window only guessed: an endpoint that takes a reply this long has a window
            // at least as long (NVIDIA's API states only "max tokens must not exceed 1048576").
            if model_info(id).is_none() && fallback.is_none() && l.context_window.is_none() {
                info.context_window = info.context_window.max(u64::from(o));
            }
            // A bound as large as the whole window is the endpoint's ceiling on `max_tokens`,
            // not a reply size (field test 2026-12-14: Nemotron 3 Ultra was asked for 1,048,576
            // reply tokens, so no reply was ever cut). Only the user's own figure stands as is.
            if *src == LimitsSource::Configured || u64::from(o) < info.context_window {
                info.max_output = o;
                reply_stated = true;
            }
        }
    }
    // A model nothing states a reply limit for: a share of its window, not a fixed figure. A
    // small model is never asked for more than it holds; a large one isn't cut to a small
    // guess. An endpoint that takes less says so when it refuses, and KodAct keeps its word.
    if model_info(id).is_none() && !reply_stated {
        info.max_output = guessed_max_output(info.context_window);
    }
    info
}

/// The reply limit assumed for a model with none stated: a quarter of its window.
pub fn guessed_max_output(window: u64) -> u32 {
    u32::try_from(window / 4).unwrap_or(u32::MAX).max(1_024)
}

/// The window assumed for a model nothing gives one for (no table entry, `modelLimits`,
/// listing, `KODACT_CONTEXT_WINDOW` or refusal yet). Large, so a large model is never held to a
/// small guess; a smaller model's endpoint refuses the first request that doesn't fit, stating
/// its window, which KodAct then uses ([`reported_window`]).
pub const GUESSED_WINDOW: u64 = 1_000_000;

fn base_info(id: &str) -> ModelInfo {
    model_info(id).cloned().unwrap_or(ModelInfo {
        id: "unknown",
        display_name: "Custom model",
        context_window: GUESSED_WINDOW,
        max_output: guessed_max_output(GUESSED_WINDOW),
        input_price: 0.0,
        output_price: 0.0,
        cache_read_price: 0.0,
        thinking: ThinkingStyle::Adaptive { off: OffMode::Disabled },
        effort_levels: &[],
        default_effort: None,
        supports_fast_mode: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use kodact_types::Usage;

    #[test]
    fn a_stated_reply_limit_is_kept_apart_from_the_window() {
        // Learned from a refusal: it replaces the guess, and the window stays unknown.
        let id = "test-reply-limit-refused";
        assert_eq!(stated_max_output(id), None);
        assert!(reported_max_output(id, 8_192));
        assert_eq!((model_info_or_default(id).max_output, stated_max_output(id)), (8_192, Some(8_192)));
        assert!(window_unknown(id) && limits_source(id) == LimitsSource::Guessed);
        assert!(!reported_max_output(id, 8_192), "nothing new");
        // A later listing that gives only the window keeps it.
        listed_limits(id, Limits { context_window: Some(524_288), max_output: None });
        let info = model_info_or_default(id);
        assert_eq!((info.context_window, info.max_output), (524_288, 8_192));
        assert!(!window_unknown(id) && limits_source(id) == LimitsSource::Listed);
        // A model in the table, or one nothing is known about, has no stated limit.
        assert_eq!(stated_max_output("claude-haiku-4-5"), None);
        assert_eq!(stated_max_output("test-reply-limit-nothing"), None);
        // modelLimits wins over a refusal.
        configure_limits("test-reply-limit-configured", Limits { context_window: None, max_output: Some(65_536) });
        assert!(!reported_max_output("test-reply-limit-configured", 8_192));
        assert_eq!(stated_max_output("test-reply-limit-configured"), Some(65_536));
    }

    #[test]
    fn configured_limits_win_over_listed_and_defaults() {
        let id = "test-unknown-model-limits";
        assert_eq!(limits_source(id), LimitsSource::Guessed);
        assert_eq!(model_info_or_default(id).context_window, GUESSED_WINDOW);
        listed_limits(id, Limits { context_window: Some(64_000), max_output: None });
        assert_eq!((model_info_or_default(id).context_window, limits_source(id)), (64_000, LimitsSource::Listed));
        configure_limits(id, Limits { context_window: Some(128_000), max_output: Some(8_192) });
        listed_limits(id, Limits { context_window: Some(32_000), max_output: None });
        let info = model_info_or_default(id);
        assert_eq!((info.context_window, info.max_output), (128_000, 8_192));
        assert_eq!(limits_source(id), LimitsSource::Configured);
    }

    /// `KODACT_CONTEXT_WINDOW` is one value for every model. Set for a small model, it must not
    /// shrink a large one whose endpoint reports its window, nor stretch a small one (docs/goal.md,
    /// "Fix, don't fit"); it still fills in for a model with no window of its own.
    #[test]
    fn a_models_own_window_wins_over_the_global_one_at_any_size() {
        // Only a model with nothing of its own waits for its endpoint's list.
        assert!(window_unknown("test-listed-later"));
        listed_limits("test-listed-later", Limits { context_window: Some(1_000_000), max_output: None });
        assert!(!window_unknown("test-listed-later"));
        assert!(!window_unknown("claude-haiku-4-5"));
        let set_for_a_small_model = Some(100_000);
        listed_limits("test-listed-large", Limits { context_window: Some(1_000_000), max_output: None });
        assert_eq!(info_with_fallback_window("test-listed-large", set_for_a_small_model).context_window, 1_000_000);
        assert_eq!(limits_source("test-listed-large"), LimitsSource::Listed);
        listed_limits("test-listed-small", Limits { context_window: Some(32_768), max_output: None });
        assert_eq!(info_with_fallback_window("test-listed-small", Some(1_000_000)).context_window, 32_768);
        // Nothing of its own: the global value, else the guess.
        assert_eq!(info_with_fallback_window("test-unlisted", set_for_a_small_model).context_window, 100_000);
        assert_eq!(info_with_fallback_window("test-unlisted", None).context_window, GUESSED_WINDOW);
        // A listing with only a reply limit: the global value still gives the window.
        listed_limits("test-listed-reply-only", Limits { context_window: None, max_output: Some(8_192) });
        let info = info_with_fallback_window("test-listed-reply-only", set_for_a_small_model);
        assert_eq!((info.context_window, info.max_output), (100_000, 8_192));
        // A known model keeps its table window.
        let known = model_info("claude-haiku-4-5").expect("in the table").context_window;
        assert_eq!(info_with_fallback_window("claude-haiku-4-5", set_for_a_small_model).context_window, known);
        // modelLimits, the user's setting for this one model, wins over its listing.
        configure_limits("test-configured-and-listed", Limits { context_window: Some(64_000), max_output: None });
        listed_limits("test-configured-and-listed", Limits { context_window: Some(1_000_000), max_output: None });
        assert_eq!(
            info_with_fallback_window("test-configured-and-listed", set_for_a_small_model).context_window,
            64_000
        );
    }

    #[test]
    fn aliases_resolve() {
        assert_eq!(resolve_model("opus"), "claude-opus-5-5");
        assert_eq!(resolve_model("Sonnet"), "claude-sonnet-5-5");
        assert_eq!(resolve_model("claude-opus-4-8"), "claude-opus-4-8");
        assert_eq!(resolve_model("my-local-model"), "my-local-model");
    }

    #[test]
    fn dated_ids_match_their_family() {
        assert_eq!(model_info("claude-haiku-4-5-20251001").unwrap().id, "claude-haiku-4-5");
        assert_eq!(model_info("claude-opus-5").unwrap().id, "claude-opus-5");
        assert!(model_info("gpt-x").is_none());
    }

    #[test]
    fn cost_is_per_million() {
        let m = model_info("claude-opus-5-5").unwrap();
        let u = Usage { input_tokens: 1_000_000, output_tokens: 1_000_000, ..Default::default() };
        assert!((m.cost(&u) - 24.0).abs() < 1e-9);
    }
}
