//! Commands that change how the session runs: `/model`, `/effort`, `/fast`,
//! `/config`, `/output-style`, `/autocompact` and `/sandbox`.
//!
//! Each applies at once. In the REPL and the TUI the change is also saved as
//! the default (the same settings file the reference writes); in `-p` and
//! stream-json it lasts for this session only, so a script never changes the
//! user's defaults by accident. `/config key=value` always saves: saving is
//! what it is for.

use std::fmt::Write as _;
use std::path::PathBuf;

use kodact_api::models::{model_info, model_info_or_default};
use kodact_config::SettingSource;
use serde_json::{json, Value};

use super::run::{err, ok};
use super::{Exec, Surface};
use crate::driver::{Driver, SessionInfo};

/// A settings file a command writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    User,
    Project,
    Local,
}

impl Scope {
    pub fn parse(s: &str) -> Option<Scope> {
        match s {
            "user" => Some(Scope::User),
            "project" => Some(Scope::Project),
            "local" => Some(Scope::Local),
            _ => None,
        }
    }

    pub fn source(self) -> SettingSource {
        match self {
            Scope::User => SettingSource::User,
            Scope::Project => SettingSource::Project,
            Scope::Local => SettingSource::Local,
        }
    }

    pub fn path(self, info: &SessionInfo) -> PathBuf {
        match self {
            Scope::User => info.user_settings.clone(),
            Scope::Project => info.cwd.join(".kodact/settings.json"),
            Scope::Local => info.cwd.join(".kodact/settings.local.json"),
        }
    }

    fn label(self) -> &'static str {
        match self {
            Scope::User => "user settings",
            Scope::Project => "project settings",
            Scope::Local => "local project settings",
        }
    }
}

/// Write `keys` = `value` (`None` removes it) to `scope`'s file and mirror it
/// in memory. Returns a sentence saying where it went, and which layer, if
/// any, overrides it.
pub(super) fn save(d: &mut Driver, scope: Scope, keys: &[&str], value: Option<Value>) -> Result<String, String> {
    let path = scope.path(&d.info);
    if matches!(scope, Scope::Local) {
        crate::ignore_local_settings(&d.info.cwd);
    }
    let written = match &value {
        Some(v) => kodact_config::write_setting(&path, keys, v.clone()),
        None => kodact_config::remove_setting(&path, keys).map(|_| ()),
    };
    written.map_err(|e| format!("could not write {}: {e}", path.display()))?;
    d.info.settings.apply(scope.source(), &path, keys, value.clone());
    let mut note = match value {
        Some(_) => format!("Saved in {} ({}).", scope.label(), path.display()),
        None => format!("Removed from {} ({}).", scope.label(), path.display()),
    };
    if let Some(l) = d.info.settings.overridden_by(scope.source(), &format!("/{}", keys.join("/"))) {
        let at = l.path.as_ref().map(|p| format!(" ({})", p.display())).unwrap_or_default();
        let _ = write!(note, " {} also sets {} and takes precedence{at}.", l.source.as_str(), keys.join("."));
    }
    Ok(note)
}

/// Save on interactive surfaces; elsewhere say the change is for this session.
fn save_default(d: &mut Driver, scope: Scope, keys: &[&str], value: Option<Value>) -> String {
    if !matches!(d.surface, Surface::Repl | Surface::Tui) {
        return "(This session only.)".into();
    }
    save(d, scope, keys, value).unwrap_or_else(|e| format!("Not saved: {e}."))
}

fn join(parts: &[String]) -> String {
    parts.iter().filter(|p| !p.is_empty()).cloned().collect::<Vec<_>>().join(" ")
}

pub(super) fn window_label(n: u64) -> String {
    if n >= 1_000_000 && n.is_multiple_of(1_000_000) {
        format!("{}M", n / 1_000_000)
    } else {
        format!("{}k", n / 1_000)
    }
}

/// `/model` with no argument: the current model and the endpoint's own list.
/// KodAct shows no built-in catalogue; any model id can be set by hand.
fn model_list(d: &Driver, failure: Option<String>) -> String {
    let current = d.engine.handle().model();
    let mut s = format!("Current model: {current}\n");
    let listed: Vec<String> = d.model_choices().into_iter().filter(|m| *m != current).collect();
    if !listed.is_empty() {
        s.push_str("\nModels this endpoint offers:\n");
        let _ = writeln!(s, "* {current}");
        for m in listed {
            let _ = writeln!(s, "  {m}");
        }
    }
    if let Some(f) = failure {
        let _ = writeln!(s, "\n(The list isn't available: {f}.)");
    }
    s.push_str("\nSwitch with /model <model id>.");
    s
}

/// Switch the running model; returns notes about settings it affects.
fn apply_model(d: &mut Driver, id: &str) -> Result<Vec<String>, String> {
    let known = model_info(id);
    if known.is_none() && d.engine.cfg.max_budget_usd.is_some() && !d.engine.cfg.pricing.contains_key(id) {
        return Err(format!(
            "{id} has no known pricing, so --max-budget-usd can't be enforced. Add it under \"modelPricing\" in settings."
        ));
    }
    let h = d.engine.handle();
    h.set_model(id);
    d.prompt.set_model(id);
    d.rebuild_system();
    d.info.init.model = id.to_string();
    let rt = h.runtime();
    let mut notes = vec![];
    let info = model_info_or_default(id);
    if let Some(e) = &rt.effort {
        if !info.effort_levels.contains(&e.as_str()) {
            notes.push(format!("Effort {e} isn't available on {}; it uses the model's default.", id));
        }
    }
    if rt.fast && !info.supports_fast_mode {
        notes.push(format!("Fast mode isn't available on {}, so it's paused.", id));
    }
    Ok(notes)
}

/// The listed model a mistyped id most likely meant: the nearest by spelling, when it is
/// close for the id's length (one letter in four) and no other is as close.
fn closest_model(listed: &[String], id: &str) -> Option<String> {
    let reach = (id.chars().count() / 4).max(1);
    let mut best: Vec<(usize, &String)> = listed
        .iter()
        .map(|m| (super::edit_distance(&id.to_lowercase(), &m.to_lowercase()), m))
        .filter(|(d, _)| *d <= reach)
        .collect();
    best.sort();
    match best.as_slice() {
        [(_, m)] => Some(m.to_string()),
        [(d0, m), (d1, _), ..] if d0 < d1 => Some(m.to_string()),
        _ => None,
    }
}

pub(super) async fn model(d: &mut Driver, args: &str) -> Exec {
    if args.is_empty() {
        let failure = d.load_models().await;
        return ok(model_list(d, failure));
    }
    // A model id is one word. More than one is a slip (`/model gpt 4o`), and taking it
    // made every later request fail, in this session and, saved as the default, the next.
    if args.split_whitespace().count() > 1 {
        return err(format!("A model id is one word, without spaces: \"{args}\" isn't one. /model lists the models."));
    }
    let id = kodact_api::resolve_model(args);
    // As a session does at start: give the endpoint a moment to list its models (and the
    // model's window), so a mistyped id is caught before it is saved.
    let _ = tokio::time::timeout(crate::LISTED_WINDOW_WAIT, d.load_models()).await;
    let mut notes = match apply_model(d, &id) {
        Ok(n) => n,
        Err(e) => return err(e),
    };
    // A model KodAct doesn't know: its endpoint states its window when asked for an impossible
    // reply (one request, refused before anything is generated), so it is learned, not guessed.
    if kodact_api::models::window_unknown(&id) && crate::probe_allowed() {
        kodact_api::probe_limits(&d.engine.provider(), &id).await;
    }
    let window = if kodact_api::models::window_unknown(&id) {
        "window unknown: set it in modelLimits".to_string()
    } else {
        format!("{} window", window_label(kodact_api::models::model_info_or_default(&id).context_window))
    };
    // Still switched: a gateway may serve names it doesn't list. But say so before the
    // first request fails, and keep it out of the saved default: a typo saved there made
    // every later session fail at its first request.
    if d.endpoint_lists(&id) == Some(false) {
        let guess = closest_model(d.models.as_deref().unwrap_or_default(), &id);
        let guess = guess.map(|m| format!(" Did you mean {m}?")).unwrap_or_default();
        notes.push(format!(
            "Your endpoint doesn't list {id}, so it's for this session only, not saved as default.{guess} /model shows the ones it lists."
        ));
        return ok(join(&[format!("Model: {id} · {window}."), notes.join(" ")]));
    }
    let saved = save_default(d, Scope::User, &["model"], Some(json!(args)));
    // Short enough for a toast: the full path is in /config.
    let saved = if saved.starts_with("Saved in ") { "(saved as default)".to_string() } else { saved };
    ok(join(&[format!("Model: {id} · {window}."), notes.join(" "), saved]))
}

pub(super) fn effort(d: &mut Driver, args: &str) -> Exec {
    let h = d.engine.handle();
    let rt = h.runtime();
    let info = model_info_or_default(&rt.model);
    let levels = info.effort_levels;
    let default = info.default_effort.unwrap_or("none");
    match args {
        "" | "status" => {
            if levels.is_empty() {
                return ok(format!("{} doesn't support effort levels.", rt.model));
            }
            let now = match &rt.effort {
                Some(e) => e.clone(),
                None => format!("auto ({}'s default: {default})", rt.model),
            };
            ok(format!("Effort: {now}\nLevels for {}: {}, or auto.", rt.model, levels.join(", ")))
        }
        _ if levels.is_empty() => err(format!("{} doesn't support effort levels.", rt.model)),
        "auto" => {
            h.set_effort(None);
            let saved = save_default(d, Scope::User, &["effortLevel"], None);
            ok(join(&[format!("Effort set to auto ({}'s default: {default}).", rt.model), saved]))
        }
        level if levels.contains(&level) => {
            h.set_effort(Some(level.to_string()));
            // `max` is for this session only, as in the reference.
            let saved = if level == "max" {
                "(max lasts for this session only.)".to_string()
            } else {
                save_default(d, Scope::User, &["effortLevel"], Some(json!(level)))
            };
            ok(join(&[format!("Set effort to {level}."), saved]))
        }
        other => err(format!("Unknown effort level {other:?}. Choose one of: {}, or auto.", levels.join(", "))),
    }
}

pub(super) fn fast(d: &mut Driver, args: &str) -> Exec {
    let h = d.engine.handle();
    let rt = h.runtime();
    let info = model_info_or_default(&rt.model);
    let supported = info.supports_fast_mode && d.engine.provider_name() != "openai";
    let on = match args {
        "" => !rt.fast,
        "on" => true,
        "off" => false,
        "status" => {
            return ok(match (rt.fast, supported) {
                (true, true) => format!("Fast mode is on for {}.", rt.model),
                (true, false) => format!("Fast mode is on but paused: {} doesn't offer it.", rt.model),
                (false, _) => "Fast mode is off.".to_string(),
            })
        }
        _ => return err("Usage: /fast [on|off|status]"),
    };
    if on && !supported {
        return err(format!("Fast mode isn't available for {}.", rt.model));
    }
    h.set_fast(on);
    let saved = save_default(d, Scope::User, &["fastMode"], Some(json!(on)));
    let text = if on {
        format!("Fast mode on: faster output from {}, at a higher price per token.", rt.model)
    } else {
        "Fast mode off.".to_string()
    };
    ok(join(&[text, saved]))
}

#[derive(Debug, Clone, Copy)]
enum Kind {
    Bool,
    Str,
    Enum(&'static [&'static str]),
    /// `auto` or a token count (`200k`).
    Window,
}

struct Key {
    name: &'static str,
    kind: Kind,
    /// Where `/config` saves it unless `--scope` says otherwise.
    scope: Scope,
    /// Takes effect in this session (otherwise from the next one).
    live: bool,
    help: &'static str,
}

/// `bypassPermissions` is left out: it takes `--dangerously-skip-permissions`. `acceptEdits` is
/// not offered (Auto replaced it); a settings file that names it still works.
const MODES: &[&str] = &["default", "plan", "dontAsk", "auto"];

const KEYS: &[Key] = &[
    Key { name: "model", kind: Kind::Str, scope: Scope::User, live: true, help: "Default model (alias or id)" },
    Key {
        name: "effortLevel",
        kind: Kind::Enum(&["low", "medium", "high", "xhigh", "auto"]),
        scope: Scope::User,
        live: true,
        help: "Reasoning effort, where the model supports it",
    },
    Key {
        name: "fastMode",
        kind: Kind::Bool,
        scope: Scope::User,
        live: true,
        help: "Fast mode, where the model offers it",
    },
    Key {
        name: "alwaysThinkingEnabled",
        kind: Kind::Bool,
        scope: Scope::User,
        live: true,
        help: "Extended thinking (false turns it off where the model allows)",
    },
    Key {
        name: "outputStyle",
        kind: Kind::Str,
        scope: Scope::Local,
        live: true,
        help: "Output style (see /output-style)",
    },
    Key {
        name: "autoCompactEnabled",
        kind: Kind::Bool,
        scope: Scope::User,
        live: true,
        help: "Summarize the conversation when the context is nearly full",
    },
    Key {
        name: "autoCompactWindow",
        kind: Kind::Window,
        scope: Scope::User,
        live: true,
        help: "Window compaction measures against: auto or 100k-1M tokens",
    },
    Key {
        name: "verification.enabled",
        kind: Kind::Bool,
        scope: Scope::User,
        live: true,
        help: "Remind the model to run the project's checks before finishing",
    },
    Key {
        name: "permissions.defaultMode",
        kind: Kind::Enum(MODES),
        scope: Scope::Local,
        live: true,
        help: "Permission mode sessions start in",
    },
    Key {
        name: "smallFastModel",
        kind: Kind::Str,
        scope: Scope::User,
        live: false,
        help: "Model for background work (titles, web summaries, checks)",
    },
    Key {
        name: "webSearch.provider",
        kind: Kind::Enum(SEARCH_ENGINES),
        scope: Scope::User,
        live: false,
        help: "Where WebSearch goes (default: the server tool, or on an OpenAI-compatible endpoint the first engine with a key)",
    },
];

/// A permission rule in `v` for a tool whose name is a slip of a built-in one's (`Bsah(rm:*)`).
pub fn misnamed_tool(v: &Value) -> Option<String> {
    use kodact_permissions::{EDIT_TOOLS, READ_TOOLS};
    let known: Vec<&str> = [EDIT_TOOLS, READ_TOOLS, &["Bash", "WebFetch", "WebSearch", "Skill", "Task"]].concat();
    let rules = ["allow", "ask", "deny"].map(|l| kodact_config::list_at(v, &format!("/permissions/{l}"))).concat();
    rules.iter().filter_map(Value::as_str).filter_map(|r| kodact_permissions::Rule::parse(r).ok()).find_map(|r| {
        let new = r.tool.len() >= 4 && !known.contains(&r.tool.as_str());
        let near = known.iter().filter(|_| new).find(|k| super::edit_distance(k, &r.tool) <= 2)?;
        Some(format!("the rule names the tool {}, which KodAct doesn't have. Did you mean {near}?", r.tool))
    })
}

/// Why settings written as `v` (one key's path and value) can't be used, if they can't.
pub fn setting_problem(v: &Value) -> Option<String> {
    if let Some(wrong) = kodact_config::wrong_types(v).into_iter().next() {
        return Some(wrong);
    }
    for list in ["allow", "ask", "deny"] {
        for r in kodact_config::list_at(v, &format!("/permissions/{list}")).iter().filter_map(Value::as_str) {
            if let Err(e) = kodact_permissions::Rule::parse(r) {
                return Some(format!("permission rule {r:?}: {e}"));
            }
        }
    }
    KEYS.iter().find_map(|k| {
        let set = v.pointer(&pointer(k.name)).filter(|x| !x.is_null())?;
        let want = match k.kind {
            Kind::Bool => (!set.is_boolean()).then(|| "true or false".to_string()),
            Kind::Str => (!set.is_string()).then(|| "text".to_string()),
            Kind::Enum(_) if k.name == "permissions.defaultMode" => {
                let known = set.as_str().is_some_and(|m| kodact_permissions::PermissionMode::parse(m).is_some());
                (!known).then(|| format!("one of {}, acceptEdits, bypassPermissions", MODES.join(", ")))
            }
            Kind::Enum(of) => {
                (!set.as_str().is_some_and(|s| of.contains(&s))).then(|| format!("one of {}", of.join(", ")))
            }
            Kind::Window => None,
        }?;
        Some(format!("{} takes {want}, not {set}", k.name))
    })
}

const SEARCH_ENGINES: &[&str] = &["server", "tavily", "brave", "searxng", "duckduckgo", "off"];

fn config_help() -> String {
    let mut s = String::from(
        "Usage: /config [key=value ...] [--scope user|project|local]\n\
         key= (no value) removes the key, restoring the default.\n\nKeys:\n",
    );
    for k in KEYS {
        let kind = match k.kind {
            Kind::Bool => "true|false".to_string(),
            Kind::Str => "text".to_string(),
            Kind::Enum(v) => v.join("|"),
            Kind::Window => "auto|<tokens>".to_string(),
        };
        let _ = writeln!(
            s,
            "  {:<24} {:<34} {} [{}{}]",
            k.name,
            kind,
            k.help,
            k.scope.label(),
            if k.live { "" } else { "; next session" }
        );
    }
    s.trim_end().to_string()
}

fn pointer(name: &str) -> String {
    format!("/{}", name.replace('.', "/"))
}

/// What the running session uses for `name`, where it knows: a flag, an environment variable or
/// a command this session may have changed it from what the settings files say.
fn in_use(d: &Driver, name: &str) -> Option<String> {
    let rt = d.engine.handle().runtime();
    Some(match name {
        "model" => rt.model,
        "effortLevel" => rt.effort.unwrap_or_else(|| "auto".into()),
        "fastMode" => rt.fast.to_string(),
        "alwaysThinkingEnabled" => (rt.max_thinking_tokens != Some(0)).to_string(),
        "outputStyle" => d.info.init.output_style.clone(),
        "autoCompactEnabled" => d.engine.cfg.auto_compact.to_string(),
        "autoCompactWindow" => d.engine.cfg.autocompact_window.map_or_else(|| "auto".into(), |n| n.to_string()),
        "verification.enabled" => d.engine.cfg.verify.is_some().to_string(),
        _ => return None,
    })
}

/// Whether the session runs on what the settings say: a model shorthand runs as its full id, and
/// an output style is saved in any case.
fn same_value(name: &str, used: &str, saved: &str) -> bool {
    used.eq_ignore_ascii_case(saved) || (name == "model" && kodact_api::resolve_model(saved) == used)
}

fn config_show(d: &Driver) -> String {
    let st = &d.info.settings;
    let mut s = String::from(
        "Settings: the value in use, and [the settings file] that sets it (none: a default, a flag or a variable):\n",
    );
    for k in KEYS {
        let p = pointer(k.name);
        let layer = st.layers.iter().rev().find(|l| l.value.pointer(&p).is_some_and(|v| !v.is_null()));
        // A string is shown bare, as it is typed after `=`.
        let saved = st.get(&p).map(|v| v.as_str().map_or_else(|| v.to_string(), str::to_string));
        let (value, from) = match (in_use(d, k.name), saved, layer) {
            (Some(used), Some(saved), Some(l)) if !same_value(k.name, &used, &saved) => {
                (used, format!("this session; {} has {saved}", l.source.as_str()))
            }
            (_, Some(saved), Some(l)) => (saved, l.source.as_str().to_string()),
            (Some(used), _, _) => (used, String::new()),
            (None, _, _) => ("(default)".into(), String::new()),
        };
        let from = if from.is_empty() { from } else { format!("  [{from}]") };
        let _ = writeln!(s, "  {:<24} {value}{from}", k.name);
    }
    let files: Vec<String> = st
        .layers
        .iter()
        .filter_map(|l| l.path.as_ref().map(|p| format!("{} ({})", p.display(), l.source.as_str())))
        .collect();
    let _ = write!(
        s,
        "\nFiles: {}\nChange one with /config key=value; /config --help lists the keys. `kodact config list` prints everything.",
        if files.is_empty() { "none".into() } else { files.join(", ") }
    );
    s
}

/// The keys a mistyped `name` most likely meant, given the value typed with it: those whose name
/// starts nearly as `name` does (a letter or two off, case aside), and that take that value. A
/// key with its own command (`theme`) is pointed there.
fn unknown_key(d: &Driver, name: &str, raw: &str) -> String {
    let typed = name.to_lowercase();
    let reach = if typed.chars().count() < 5 { 1 } else { 2 };
    let mut near: Vec<(usize, &Key)> = KEYS
        .iter()
        .map(|k| {
            let key = k.name.to_lowercase();
            let head: String = key.chars().take(typed.chars().count()).collect();
            (super::edit_distance(&typed, &key).min(super::edit_distance(&typed, &head)), k)
        })
        .filter(|(dist, k)| *dist <= reach && parse_value(k, raw).is_ok())
        .collect();
    near.sort_by_key(|(dist, _)| *dist);
    if let Some(best) = near.first().map(|(dist, _)| *dist) {
        near.retain(|(dist, _)| *dist == best);
    }
    let names: Vec<&str> = near.iter().map(|(_, k)| k.name).collect();
    match names.as_slice() {
        [one] => return format!("Unknown setting {name:?}. Did you mean {one}? /config {one}={raw}"),
        [_, ..] => return format!("Unknown setting {name:?}. Did you mean {}?", names.join(" or ")),
        [] => {}
    }
    if d.catalog.closest(name, d.surface).is_some_and(|c| c == typed) {
        return format!("{name} isn't a /config key: /{typed} sets it.");
    }
    let all: Vec<&str> = KEYS.iter().map(|k| k.name).collect();
    format!("Unknown setting {name:?}. Settable here: {}.", all.join(", "))
}

/// Parse `raw` for `key`; `Ok(None)` removes the key.
fn parse_value(k: &Key, raw: &str) -> Result<Option<Value>, String> {
    if raw.is_empty() {
        return Ok(None);
    }
    match k.kind {
        Kind::Bool => match raw {
            "true" | "on" | "yes" => Ok(Some(json!(true))),
            "false" | "off" | "no" => Ok(Some(json!(false))),
            _ => Err(format!("{}: expected true or false, got {raw:?}", k.name)),
        },
        Kind::Str => Ok(Some(json!(raw))),
        // Effort `auto` means "no level set": the model's default.
        Kind::Enum(v) if v.contains(&raw) => Ok((k.name != "effortLevel" || raw != "auto").then(|| json!(raw))),
        Kind::Enum(v) => Err(format!("{}: expected one of {}, got {raw:?}", k.name, v.join(", "))),
        Kind::Window => match crate::parse_autocompact(raw) {
            Ok(Some(n)) => Ok(Some(json!(n))),
            Ok(None) => Ok(None),
            Err(e) => Err(format!("{}: {}", k.name, e.to_string().replace("--autocompact", "the window"))),
        },
    }
}

/// The model a new session starts with once `scope`'s file no longer names one. `None` when that
/// is the built-in default and the endpoint doesn't have it: every request would fail.
fn model_without(d: &Driver, scope: Scope) -> Option<String> {
    let mut settings = d.info.settings.clone();
    settings.apply(scope.source(), &scope.path(&d.info), &["model"], None);
    let named = crate::env_nonempty("KODACT_MODEL").or_else(|| settings.str("/model").map(str::to_string));
    match named {
        Some(m) => Some(kodact_api::resolve_model(&m)),
        None => {
            let default = kodact_api::resolve_model("default");
            (d.endpoint_lists(&default) != Some(false)).then_some(default)
        }
    }
}

/// Apply a validated value to the running session; returns a note, if any.
fn apply_key(d: &mut Driver, scope: Scope, name: &str, value: &Option<Value>) -> Result<Option<String>, String> {
    let h = d.engine.handle();
    let b = value.as_ref().and_then(Value::as_bool);
    let st = value.as_ref().and_then(Value::as_str);
    match name {
        "model" => {
            let id = match st {
                Some(m) => kodact_api::resolve_model(m),
                None => match model_without(d, scope) {
                    Some(m) => m,
                    None => return Ok(Some(format!("This session stays on {}.", h.model()))),
                },
            };
            let notes = apply_model(d, &id)?;
            Ok((!notes.is_empty()).then(|| notes.join(" ")))
        }
        "effortLevel" => {
            h.set_effort(st.map(str::to_string));
            Ok(None)
        }
        "fastMode" => {
            let on = b.unwrap_or(false);
            h.set_fast(on);
            let supported = model_info_or_default(&h.model()).supports_fast_mode;
            Ok((on && !supported).then(|| "Fast mode is paused: the current model doesn't offer it.".to_string()))
        }
        "alwaysThinkingEnabled" => {
            h.set_max_thinking_tokens(if b == Some(false) { Some(0) } else { None });
            Ok(None)
        }
        "outputStyle" => {
            set_style(d, st.unwrap_or("default"))?;
            Ok(None)
        }
        "autoCompactEnabled" => {
            d.engine.cfg.auto_compact = b.unwrap_or(true);
            Ok(None)
        }
        "autoCompactWindow" => {
            d.engine.cfg.autocompact_window = value.as_ref().and_then(Value::as_u64);
            Ok(None)
        }
        "verification.enabled" => {
            // The settings in memory still hold the old value: judge by the new one.
            let mut settings = d.info.settings.clone();
            settings.apply(SettingSource::Flag, std::path::Path::new(""), &["verification", "enabled"], value.clone());
            d.engine.cfg.verify = if b == Some(false) {
                None
            } else {
                crate::verify_config(&settings, &d.info.cwd, d.engine.cfg.autonomous)
            };
            d.engine.cfg.edit_diagnostics = crate::edit_diagnostics(&settings, d.engine.cfg.verify.is_some());
            d.engine.cfg.language_servers = crate::language_servers(&settings, d.engine.cfg.verify.is_some());
            d.engine.cfg.formatters = crate::formatters(&settings, d.engine.cfg.verify.is_some());
            // The prompt's "run these checks" line follows.
            d.prompt.env.checks = d.engine.cfg.verify.as_ref().map(|v| v.commands.clone()).unwrap_or_default();
            d.rebuild_system();
            Ok(None)
        }
        "permissions.defaultMode" => {
            let mode = kodact_permissions::PermissionMode::parse(st.unwrap_or("default"))
                .ok_or_else(|| "unknown permission mode".to_string())?;
            h.set_permission_mode(mode);
            Ok(None)
        }
        _ => Ok(Some(format!("{name} applies from the next session."))),
    }
}

pub(super) async fn config(d: &mut Driver, args: &str) -> Exec {
    if args.is_empty() {
        return ok(config_show(d));
    }
    let mut words: Vec<&str> = args.split_whitespace().collect();
    if words.iter().any(|w| matches!(*w, "--help" | "-h" | "help")) {
        return ok(config_help());
    }
    let mut scope = None;
    if let Some(i) = words.iter().position(|w| *w == "--scope") {
        let Some(s) = words.get(i + 1).and_then(|s| Scope::parse(s)) else {
            return err("--scope takes user, project or local.");
        };
        scope = Some(s);
        words.drain(i..=i + 1);
    }
    // Validate everything before writing anything.
    let mut changes = vec![];
    for w in &words {
        let Some((name, raw)) = w.split_once('=') else {
            return err(format!("Expected key=value, got {w:?}. /config --help lists the keys."));
        };
        let Some(k) = KEYS.iter().find(|k| k.name == name) else {
            return err(unknown_key(d, name, raw));
        };
        let value = match parse_value(k, raw) {
            Ok(v) => v,
            Err(e) => return err(e),
        };
        if k.name == "outputStyle" {
            if let Some(name) = value.as_ref().and_then(Value::as_str) {
                if kodact_agents::styles::find(&d.catalog.styles, name).is_none() {
                    return err(format!("No output style named {name:?}. /output-style lists them."));
                }
            }
        }
        changes.push((k, value));
    }
    if changes.iter().any(|(k, v)| k.name == "model" && v.is_none()) {
        // Whether the endpoint has the model the session would go back to.
        let _ = tokio::time::timeout(crate::LISTED_WINDOW_WAIT, d.load_models()).await;
    }
    let mut out = vec![];
    for (k, value) in changes {
        let applied = match apply_key(d, scope.unwrap_or(k.scope), k.name, &value) {
            Ok(note) => note,
            Err(e) => return err(format!("{}: {e}", k.name)),
        };
        let keys: Vec<&str> = k.name.split('.').collect();
        match save(d, scope.unwrap_or(k.scope), &keys, value.clone()) {
            Ok(note) => {
                let shown = value.map(|v| v.to_string()).unwrap_or_else(|| "(default)".into());
                let applied = applied.map(|a| format!(" {a}")).unwrap_or_default();
                out.push(format!("{} = {shown}. {note}{applied}", k.name));
            }
            Err(e) => return err(e),
        }
    }
    ok(out.join("\n"))
}

/// Switch the output style: the system prompt is rebuilt, and it applies from the next request.
pub fn set_style(d: &mut Driver, name: &str) -> Result<(), String> {
    let style = kodact_agents::styles::find(&d.catalog.styles, name)
        .ok_or_else(|| format!("No output style named {name:?}. /output-style lists them."))?
        .clone();
    d.prompt.output_style = Some(style.prompt.clone()).filter(|p| !p.is_empty());
    d.rebuild_system();
    d.info.init.output_style = style.name;
    Ok(())
}

pub(super) fn output_style(d: &mut Driver, args: &str) -> Exec {
    if args.is_empty() {
        let mut s = String::from("Output styles:\n");
        for st in &d.catalog.styles {
            let _ = writeln!(
                s,
                "{} {} - {}",
                if st.name == d.info.init.output_style { "*" } else { " " },
                st.name,
                st.description
            );
        }
        s.push_str("\nSwitch with /output-style <name>.");
        return ok(s);
    }
    if let Err(e) = set_style(d, args) {
        return err(e);
    }
    let name = d.info.init.output_style.clone();
    let saved = save_default(d, Scope::Local, &["outputStyle"], Some(json!(name)));
    ok(join(&[format!("Output style set to {name}. It applies from your next message."), saved]))
}

pub(super) fn autocompact(d: &mut Driver, args: &str) -> Exec {
    let model = d.engine.handle().model();
    match args {
        "" | "status" => {
            let window = d.engine.context_window(&model);
            let source = if d.engine.cfg.autocompact_window.is_some() { "set" } else { "the model's window" };
            ok(if d.engine.cfg.auto_compact {
                format!(
                    "Auto-compact is on: KodAct summarizes the conversation at about {} tokens of a {} window ({source}).",
                    super::run::thousands(d.engine.autocompact_at(&model)),
                    window_label(window),
                )
            } else {
                "Auto-compact is off. /autocompact on turns it back on.".into()
            })
        }
        "on" | "off" => {
            let on = args == "on";
            d.engine.cfg.auto_compact = on;
            let saved = save_default(d, Scope::User, &["autoCompactEnabled"], Some(json!(on)));
            ok(join(&[format!("Auto-compact {args}."), saved]))
        }
        v => match crate::parse_autocompact(v) {
            Ok(window) => {
                d.engine.cfg.autocompact_window = window;
                let saved = save_default(d, Scope::User, &["autoCompactWindow"], window.map(|n| json!(n)));
                let what = match window {
                    Some(n) => format!("Auto-compact now measures against a {} window.", window_label(n)),
                    None => "Auto-compact now measures against the model's window.".to_string(),
                };
                ok(join(&[what, saved]))
            }
            Err(_) => err("Usage: /autocompact [on|off|auto|<tokens, 100k-1M>]"),
        },
    }
}

pub(super) fn sandbox(d: &mut Driver, args: &str) -> Exec {
    let ctx = d.engine.tool_ctx().clone();
    let backend = kodact_tools::sandbox::backend();
    if matches!(args, "" | "status") {
        return ok(match (ctx.sandbox_policy(), backend) {
            (Some(p), Some(b)) => format!(
                "Sandbox: {} (network {}), via {b:?}. Shell commands run confined.",
                p.mode.as_str(),
                if p.network { "on" } else { "off" }
            ),
            (Some(p), None) => format!("Sandbox: {} requested, but no sandbox is available here.", p.mode.as_str()),
            (None, Some(b)) => format!("Sandbox: off ({b:?} is available). /sandbox on confines shell commands."),
            (None, None) => {
                format!("Sandbox: off. None is available: {}.", kodact_tools::sandbox::unavailable_reason())
            }
        });
    }
    let wanted = if args == "on" { "workspace-write" } else { args };
    let Some(mode) = kodact_tools::sandbox::SandboxMode::parse(wanted) else {
        return err("Usage: /sandbox [on|off|read-only|workspace-write|status]");
    };
    if mode.is_some() && backend.is_none() {
        return err(format!("No sandbox is available here: {}.", kodact_tools::sandbox::unavailable_reason()));
    }
    let st = &d.info.settings;
    ctx.set_sandbox(mode.map(|mode| kodact_tools::sandbox::SandboxPolicy {
        mode,
        network: st.bool("/sandbox/network").unwrap_or(false),
        writable_roots: vec![],
        extra_writable: st.strings("/sandbox/writableRoots").into_iter().map(PathBuf::from).collect(),
    }));
    let name = mode.map(|m| m.as_str()).unwrap_or("off");
    let saved = save_default(d, Scope::Local, &["sandbox", "mode"], Some(json!(name)));
    // Background shells keep the sandbox they started with.
    let running: Vec<String> = ctx
        .shells
        .list()
        .into_iter()
        .filter(|s| matches!(s.status(), kodact_tools::shells::ShellStatus::Running))
        .map(|s| s.id().to_string())
        .collect();
    let earlier = (!running.is_empty() && mode.is_some()).then(|| {
        format!(
            "Background shells started earlier keep running as they were ({}); /tasks stop <id> ends one.",
            running.join(", ")
        )
    });
    ok(join(&[
        match mode {
            Some(_) => format!("Sandbox {name}: shell commands run confined from now on."),
            None => "Sandbox off: shell commands run unconfined (and ask for approval as usual).".into(),
        },
        earlier.unwrap_or_default(),
        saved,
    ]))
}

pub(super) fn advisor(d: &mut Driver, args: &str) -> Exec {
    let current = d.advisor.read().unwrap().clone();
    match args {
        "" | "status" => ok(match current {
            Some(m) => format!("Advisor: {m}. KodAct can ask it for advice at key moments; /advisor off stops that."),
            None => "No advisor is set. /advisor <model id> lets KodAct consult a second model before risky changes, when stuck, and before calling work done."
                .to_string(),
        }),
        "off" | "none" => {
            *d.advisor.write().unwrap() = None;
            let saved = save_default(d, Scope::User, &["advisorModel"], None);
            ok(join(&["Advisor off.".to_string(), saved]))
        }
        // As for /model: every question to such an advisor would fail.
        name if name.contains(char::is_whitespace) => {
            err(format!("A model id is one word, without spaces: \"{name}\" isn't one. /model lists the models."))
        }
        name => {
            let id = kodact_api::resolve_model(name);
            if model_info(&id).is_none()
                && d.engine.cfg.max_budget_usd.is_some()
                && !d.engine.cfg.pricing.contains_key(&id)
            {
                return err(format!("{id} has no known pricing, so --max-budget-usd couldn't count its cost."));
            }
            *d.advisor.write().unwrap() = Some(id.clone());
            let saved = save_default(d, Scope::User, &["advisorModel"], Some(json!(name)));
            ok(join(&[
                format!("Advisor set to {id}. KodAct can now ask it for advice; each question is a request to that model."),
                saved,
            ]))
        }
    }
}

/// The styles of the terminal UI: how its front page, chat and prompt are laid out.
pub const STYLES: [(&str, &str); 6] = [
    ("frame", "The name and one panel that shows the mode, model and context; the keys that help now"),
    ("glow", "Centred, the name glowing lime, quiet steps and a glowing prompt"),
    ("card", "A card with the mark and the session, one card per turn"),
    ("ledger", "Aligned left, past work numbered, times and voices down the side"),
    ("status", "Readouts of the session, a header bar, approvals over the thread"),
    ("bare", "One prompt in the middle and nothing else; plain steps and answers"),
];

/// The colour themes of the terminal UI.
pub const THEMES: [(&str, &str); 4] = [
    ("auto", "Follow the terminal's background (COLORFGBG), else dark"),
    ("dark", "For dark terminal backgrounds"),
    ("light", "For light backgrounds"),
    ("none", "No colours: bold, dim and reverse only"),
];

fn tui_only(d: &Driver, name: &str) -> Option<Exec> {
    (d.surface != Surface::Tui).then(|| err(format!("/{name} works only in the terminal UI.")))
}

/// `/theme [style|colours]`: a style of the terminal UI (saved as `tuiStyle`) or its
/// colours (saved as `theme`), both in user settings; the UI applies them.
pub(super) fn theme(d: &mut Driver, args: &str) -> Exec {
    if let Some(e) = tui_only(d, "theme") {
        return e;
    }
    let colours = d.info.settings.str("/theme").unwrap_or("auto").to_string();
    let style = d.info.settings.str("/tuiStyle").unwrap_or(STYLES[0].0).to_string();
    if args.is_empty() {
        let mut s = format!("Style: {style} · colours: {colours}\n\nStyles\n");
        for (name, what) in STYLES {
            let _ = writeln!(s, "  {name:<10} {what}");
        }
        s.push_str("\nColours\n");
        for (name, what) in THEMES {
            let _ = writeln!(s, "  {name:<10} {what}");
        }
        s.push_str("\nChoose one with /theme <name>.");
        return ok(s);
    }
    let arg = args.trim().to_ascii_lowercase();
    // The style names from before KodAct was renamed.
    let arg = match arg.as_str() {
        "forgeframe" => "frame".to_string(),
        "molten" => "glow".to_string(),
        "anvil" => "card".to_string(),
        _ => arg,
    };
    if let Some((name, _)) = STYLES.iter().find(|(n, _)| *n == arg) {
        let saved = save_default(d, Scope::User, &["tuiStyle"], Some(json!(name)));
        return ok(join(&[format!("Style set to {name}."), saved]));
    }
    let Some((name, _)) = THEMES.iter().find(|(n, _)| *n == arg) else {
        let names: Vec<&str> = STYLES.iter().chain(THEMES.iter()).map(|(n, _)| *n).collect();
        return err(format!("No theme {args:?}. Choose one of: {}.", names.join(", ")));
    };
    let saved = save_default(d, Scope::User, &["theme"], Some(json!(name)));
    ok(join(&[format!("Colours set to {name}."), saved]))
}

/// `/statusline [command|off]`: the `statusLine` setting. The UI runs the
/// command with the session as JSON on stdin and shows its first line.
pub(super) fn statusline(d: &mut Driver, args: &str) -> Exec {
    if let Some(e) = tui_only(d, "statusline") {
        return e;
    }
    match args {
        "" => ok(match d.info.settings.str("/statusLine/command") {
            Some(c) => format!(
                "Status line command: {c}\nIt gets the session as JSON on stdin; its first output line is shown. \
                 /statusline off removes it."
            ),
            None => "No status line command. Set one with /statusline <command>: it gets the session as JSON on \
                     stdin (model, cwd, session_id, cost, context) and its first output line is shown."
                .into(),
        }),
        "off" | "remove" | "clear" => {
            let saved = save_default(d, Scope::User, &["statusLine"], None);
            ok(join(&["Status line command removed.".to_string(), saved]))
        }
        cmd => {
            let saved = save_default(d, Scope::User, &["statusLine"], Some(json!({"type": "command", "command": cmd})));
            ok(join(&[format!("Status line command set to: {cmd}"), saved]))
        }
    }
}
