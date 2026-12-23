//! Several endpoints: `endpoints` in your own settings names each endpoint a model may be on, so
//! a session switches between models on different gateways, providers and local servers without
//! a restart (`kodact_api::route` says which request goes where).
//!
//! ```json
//! "endpoints": {
//!   "work":   {"type": "openai", "baseUrl": "https://llm-proxy.example.com", "apiKeyEnv": "WORK_KEY", "models": ["kgpt-*"]},
//!   "google": {"type": "gemini", "apiKeyEnv": "GEMINI_KEY"},
//!   "local":  {"type": "openai", "baseUrl": "http://localhost:8000/v1"}
//! }
//! ```
//!
//! An endpoint has a `type` (`openai`, `gemini` or `messages`), a `baseUrl` (Gemini's and the
//! Messages API's have defaults), its key from `apiKeyEnv` (the variable that holds it, read from
//! the environment or the `env` block of your own settings) or `apiKeyHelper` (a command that
//! prints it), `authHeader` as for the single endpoint, and `models`: ids or `*` patterns it
//! serves. The endpoint the session's own variables and settings choose stays, as `default`,
//! and takes the models no endpoint claims; `defaultEndpoint` names another for that.
//!
//! An endpoint's name before a model id (`work/kgpt-reasoning-text`) may be written in any case.
//!
//! Only your own settings (user, local, `--settings`, managed) can name endpoints: a project's
//! shared `.kodact/settings.json` can't, or a repository could send your key to its own server.

use std::sync::Arc;

use kodact_api::route::{Route, RoutedProvider};
use kodact_api::Provider;
use kodact_config::LoadedSettings;
use serde_json::{Map, Value};

use crate::keyed::Keyed;
use crate::CoreError;

/// The name the session's own endpoint has among the others.
pub const DEFAULT_NAME: &str = "default";

/// The endpoints your own settings name, in order (a later layer replaces an endpoint of the
/// same name), with a warning for each a project's shared settings tried to add.
pub(crate) fn configured(settings: &LoadedSettings, warnings: &mut Vec<String>) -> Vec<(String, Value)> {
    let mut out: Vec<(String, Value)> = vec![];
    for layer in &settings.layers {
        let Some(endpoints) = layer.value.get("endpoints") else { continue };
        if !crate::endpoint::TRUSTED.contains(&layer.source) {
            let file = layer.path.as_ref().map(|p| p.display().to_string()).unwrap_or_else(|| "settings".into());
            warnings.push(format!(
                "endpoints in {file} are ignored: a project's shared settings can't choose where requests and keys \
                 go. Name them in your own settings ({}) or .kodact/settings.local.json.",
                kodact_config::config_dir().join("settings.json").display()
            ));
            continue;
        }
        let Some(map) = endpoints.as_object() else {
            warnings.push(
                "endpoints is ignored: it takes an object of endpoints by name, as {\"work\": {\"type\": \"openai\", \
                 \"baseUrl\": \"https://…/v1\", \"apiKeyEnv\": \"WORK_KEY\"}}"
                    .into(),
            );
            continue;
        };
        for (name, v) in map {
            out.retain(|(n, _)| n != name);
            out.push((name.clone(), v.clone()));
        }
    }
    out
}

/// `text` for the life of the program: an endpoint's name in the errors its requests give
/// ([`kodact_api::auth::Origin`]). Each text is kept once, however often sessions are rebuilt.
fn kept(text: String) -> &'static str {
    static KEPT: std::sync::Mutex<std::collections::BTreeSet<&'static str>> =
        std::sync::Mutex::new(std::collections::BTreeSet::new());
    let mut all = KEPT.lock().unwrap();
    if let Some(s) = all.get(text.as_str()) {
        return s;
    }
    let s: &'static str = Box::leak(text.into_boxed_str());
    all.insert(s);
    s
}

const FIELDS: [&str; 6] = ["type", "baseUrl", "apiKeyEnv", "apiKeyHelper", "authHeader", "models"];

/// The variable `apiKeyEnv` names, or why it can't be one. A key pasted there is never shown.
fn key_variable<'a>(var: &'a str, settings: &LoadedSettings) -> Result<&'a str, String> {
    let name =
        !var.starts_with(|c: char| c.is_ascii_digit()) && var.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    let like_a_key =
        var.len() >= 20 && var.chars().any(|c| c.is_ascii_digit()) && var.chars().any(|c| c.is_ascii_lowercase());
    if name && (!like_a_key || key_from_env(var, settings).is_some()) {
        return Ok(var);
    }
    Err("apiKeyEnv takes the name of a variable that holds the key, and what is there isn't one (is it the key \
         itself?). Put the key in a variable, say WORK_KEY, and name that"
        .into())
}

/// What is wrong or left out in an endpoint's entry, short of it being unusable.
fn entry_notes(o: &Map<String, Value>) -> Vec<String> {
    let mut notes: Vec<String> = vec![];
    for k in o.keys().filter(|k| !FIELDS.contains(&k.as_str())) {
        notes.push(match k.as_str() {
            "apiKey" | "key" | "token" => {
                format!("\"{k}\" isn't read, so no key is sent: put the key in a variable and name it in \"apiKeyEnv\"")
            }
            _ => format!("\"{k}\" isn't read; an endpoint takes {}", FIELDS.join(", ")),
        });
    }
    let url = o.get("baseUrl").and_then(Value::as_str).unwrap_or_default();
    if url.trim_end_matches('/').ends_with("/chat/completions") {
        notes
            .push("baseUrl ends in /chat/completions, which KodAct adds itself: set it to the part before that".into());
    }
    notes
}

/// One endpoint's provider, from its settings entry.
fn endpoint(
    name: &str,
    v: &Value,
    settings: &LoadedSettings,
    shell: &kodact_platform::shell::ShellChoice,
) -> Result<(Arc<dyn Provider>, Vec<String>), String> {
    use kodact_api::auth::{Backend, KeyFrom, Origin};
    let o: &Map<String, Value> = v.as_object().ok_or("is not an object")?;
    let s = |k: &str| o.get(k).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty());
    let models: Vec<String> = match o.get("models") {
        None => vec![],
        Some(Value::Array(a)) => a.iter().filter_map(Value::as_str).map(str::to_string).collect(),
        Some(Value::String(one)) => vec![one.clone()],
        Some(_) => return Err("\"models\" takes a list of model ids or patterns".into()),
    };
    let backend = match s("type").unwrap_or("openai") {
        "openai" => Backend::OpenAi,
        "gemini" => Backend::Gemini,
        "messages" => Backend::Messages,
        other => return Err(format!("\"type\" is {other:?}: it takes openai, gemini or messages")),
    };
    if let Some(url) = s("baseUrl") {
        if kodact_api::auth::parse_base_url(url).is_err() {
            return Err(format!(
                "baseUrl is not a valid http:// or https:// URL: \"{}\"",
                kodact_config::redact_text(url)
            ));
        }
    }
    let place = kept(format!("endpoints.{name}"));
    let origin = |key_from| Origin { backend, url_from: Some(kept(format!("{place}.baseUrl"))), key_from };
    if let Some(var) = s("apiKeyEnv") {
        let var = key_variable(var, settings)?;
        let key = key_from_env(var, settings).ok_or(format!("apiKeyEnv names {var}, which isn't set"))?;
        let p = with_key(o, backend, Some(key))?;
        return Ok((Arc::new(Keyed::new(p, None, Some(origin(KeyFrom::Variable(kept(var.into())))))), models));
    }
    let Some(cmd) = s("apiKeyHelper") else {
        let p = with_key(o, backend, None)?;
        return Ok((Arc::new(Keyed::new(p, None, Some(origin(KeyFrom::NoneFor(place))))), models));
    };
    let setting = kept(format!("{place}.apiKeyHelper"));
    let p = with_key(o, backend, Some(super::run_key_helper(cmd, setting, shell, super::HelperRun::AtStart)?))?;
    let (o, cmd, shell) = (o.clone(), cmd.to_string(), shell.clone());
    let remake: crate::keyed::Remake = Arc::new(move || {
        with_key(&o, backend, Some(super::run_key_helper(&cmd, setting, &shell, super::HelperRun::Again)?))
    });
    Ok((Arc::new(Keyed::new(p, Some(remake), Some(origin(KeyFrom::Helper(setting))))), models))
}

/// The key in `var`: from the environment, else the `env` block of your own settings.
fn key_from_env(var: &str, settings: &LoadedSettings) -> Option<String> {
    let from_block = || {
        settings
            .layers
            .iter()
            .rev()
            .filter(|l| crate::endpoint::TRUSTED.contains(&l.source))
            .find_map(|l| l.value.pointer(&format!("/env/{var}")).and_then(Value::as_str).map(str::to_string))
    };
    std::env::var(var).ok().filter(|k| !k.trim().is_empty()).or_else(from_block)
}

/// The provider an endpoint's entry `o` describes, sending `key`.
fn with_key(
    o: &Map<String, Value>,
    backend: kodact_api::auth::Backend,
    key: Option<String>,
) -> Result<Arc<dyn Provider>, String> {
    use kodact_api::auth::Backend;
    let s = |k: &str| o.get(k).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty());
    // The engine is the one layer that retries (see `SESSION_PROVIDER_RETRIES`).
    let retries = Some(super::SESSION_PROVIDER_RETRIES);
    let provider: Arc<dyn Provider> = match backend {
        Backend::OpenAi => {
            let base_url = s("baseUrl").ok_or("an openai endpoint needs \"baseUrl\"")?.to_string();
            let auth_header = s("authHeader").filter(|h| !h.eq_ignore_ascii_case("bearer")).map(str::to_string);
            let mut cfg = kodact_api::openai::OpenAiConfig {
                base_url,
                api_key: key,
                auth_header,
                extra_headers: super::custom_headers(),
                ..Default::default()
            };
            if let Some(n) = retries {
                cfg.max_retries = n;
            }
            Arc::new(kodact_api::openai::OpenAiProvider::new(cfg).map_err(|e| e.to_string())?)
        }
        Backend::Gemini => {
            use kodact_api::gemini::AuthHeader;
            let auth_header = match s("authHeader") {
                Some(h) => AuthHeader::parse(h).ok_or("\"authHeader\" takes x-goog-api-key, bearer, both or auto")?,
                None => AuthHeader::Auto,
            };
            let mut cfg = kodact_api::gemini::GeminiConfig {
                base_url: s("baseUrl").unwrap_or(crate::endpoint::GEMINI_DEFAULT_URL).to_string(),
                api_key: key,
                auth_header,
                extra_headers: super::custom_headers(),
                ..Default::default()
            };
            if let Some(n) = retries {
                cfg.max_retries = n;
            }
            Arc::new(kodact_api::gemini::GeminiProvider::new(cfg).map_err(|e| e.to_string())?)
        }
        Backend::Messages => {
            let mut cfg = kodact_api::messages::MessagesConfig::default();
            if let Some(u) = s("baseUrl") {
                cfg.base_url = u.to_string();
            }
            if s("authHeader").is_some_and(|h| h.eq_ignore_ascii_case("bearer")) {
                cfg.auth_token = key;
            } else {
                cfg.api_key = key;
            }
            cfg.extra_headers = super::custom_headers();
            if let Some(n) = retries {
                cfg.max_retries = n;
            }
            Arc::new(kodact_api::messages::MessagesProvider::new(cfg).map_err(|e| e.to_string())?)
        }
    };
    Ok(provider)
}

/// The session's provider when endpoints are named: each one, then the session's own endpoint
/// (`default`) when it can be made, every one wrapped by `limit` (its own concurrency limit).
/// An endpoint that can't be made is left out with a warning; with none left, the session fails.
pub(crate) fn routed(
    named: Vec<(String, Value)>,
    own: Result<Arc<dyn Provider>, CoreError>,
    settings: &LoadedSettings,
    shell: &kodact_platform::shell::ShellChoice,
    limit: &dyn Fn(Arc<dyn Provider>) -> Arc<dyn Provider>,
    warnings: &mut Vec<String>,
) -> Result<Arc<dyn Provider>, CoreError> {
    let mut routes = vec![];
    for (name, v) in &named {
        if name == DEFAULT_NAME || name.contains('/') || name.trim().is_empty() {
            warnings.push(format!("endpoints.{name}: that name can't be used (\"default\" is taken, and no \"/\")"));
            continue;
        }
        for note in v.as_object().map(entry_notes).unwrap_or_default() {
            warnings.push(format!("endpoints.{name}: {note}"));
        }
        match endpoint(name, v, settings, shell) {
            Ok((p, models)) => routes.push(Route::new(name.clone(), limit(p), models)),
            Err(e) => warnings.push(format!("endpoints.{name}: {e}; its models go to the other endpoints")),
        }
    }
    let own_index = match own {
        Ok(p) => {
            routes.push(Route::new(DEFAULT_NAME, limit(p), vec![]));
            Some(routes.len() - 1)
        }
        // Without a variable or setting of its own, the session needs none: the endpoints serve it.
        Err(e) if !routes.is_empty() => {
            tracing::debug!(%e, "no endpoint of the session's own; the named endpoints serve it");
            None
        }
        Err(e) => return Err(e),
    };
    if routes.is_empty() {
        return Err(CoreError::Auth("none of the endpoints in \"endpoints\" could be used: see the warnings".into()));
    }
    // From your own settings only, as the endpoints themselves.
    let wanted = settings
        .layers
        .iter()
        .rev()
        .filter(|l| crate::endpoint::TRUSTED.contains(&l.source))
        .find_map(|l| l.value.get("defaultEndpoint").and_then(Value::as_str).map(str::to_string));
    let default = match wanted.as_deref() {
        Some(n) => match routes.iter().position(|r| r.name == n) {
            Some(i) => i,
            None => {
                warnings.push(format!("defaultEndpoint is {n:?}, which no endpoint is called"));
                own_index.unwrap_or(0)
            }
        },
        None => own_index.unwrap_or(0),
    };
    Ok(Arc::new(RoutedProvider::new(routes, default)))
}

/// `kodact doctor`: each named endpoint, its URL and its key, without running a helper or asking
/// the endpoint anything ([`probes`] does).
pub(crate) fn checks(settings: &LoadedSettings) -> Vec<crate::doctor::Check> {
    let mut warnings = vec![];
    let named = configured(settings, &mut warnings);
    let check = |ok, detail| crate::doctor::Check { note: false, ok, name: "endpoints", detail };
    let mut out: Vec<_> = warnings.into_iter().map(|w| check(false, w)).collect();
    for (name, v) in named {
        let Some(o) = v.as_object() else {
            out.push(check(false, format!("{name}: is not an object")));
            continue;
        };
        let s = |k: &str| o.get(k).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty());
        let kind = s("type").unwrap_or("openai");
        let mut problems = entry_notes(o);
        let url = match s("baseUrl") {
            Some(u) if kodact_api::auth::parse_base_url(u).is_err() => {
                problems.push("baseUrl is not a valid http:// or https:// URL".into());
                kodact_config::redact_text(u)
            }
            Some(u) => kodact_api::auth::display_url(u),
            None if kind == "openai" => {
                problems.push("an openai endpoint needs \"baseUrl\"".into());
                "no URL".into()
            }
            None => "its default host".into(),
        };
        let key = match (s("apiKeyEnv").map(|v| key_variable(v, settings)), s("apiKeyHelper")) {
            (Some(Ok(var)), _) => match key_from_env(var, settings) {
                Some(k) => format!("key from {var} ({})", crate::endpoint::mask(&k)),
                None => {
                    problems.push(format!("apiKeyEnv names {var}, which isn't set"));
                    "no key".into()
                }
            },
            (Some(Err(why)), _) => {
                problems.push(why);
                "no key".into()
            }
            (None, Some(_)) => "key from its apiKeyHelper (not run; `kodact doctor --probe` runs it)".into(),
            (None, None) => "no key".into(),
        };
        let wrong = problems.iter().map(|p| format!("; {p}")).collect::<String>();
        out.push(check(problems.is_empty(), format!("{name}: {kind} at {url}, {key}{wrong}")));
    }
    out
}

/// `kodact doctor --probe`: each named endpoint asked for its model list, with its own key.
pub async fn probes(cwd: &std::path::Path) -> Vec<crate::doctor::Check> {
    let settings = kodact_config::load_settings(&kodact_config::SettingsOptions::new(cwd));
    let shell = crate::session_shell(&settings);
    let asked = configured(&settings, &mut vec![]).into_iter().map(|(name, v)| {
        let (settings, shell) = (settings.clone(), shell.clone());
        async move {
            let made = {
                let name = name.clone();
                tokio::task::spawn_blocking(move || endpoint(&name, &v, &settings, &shell)).await
            };
            let (ok, detail) = match made {
                Ok(Ok((p, _))) => match tokio::time::timeout(std::time::Duration::from_secs(10), p.probe()).await {
                    Err(_) => (false, "no answer within 10 seconds".to_string()),
                    Ok(None) => (true, "has no model list to ask; the first request checks the key".into()),
                    Ok(Some(Ok(n))) => (true, format!("answered the model list: the key works ({n} models listed)")),
                    Ok(Some(Err(kodact_api::ApiError::Http { status: 404, .. }))) => {
                        (true, "answered 404 for the model list: reachable, and the key wasn't checked".into())
                    }
                    Ok(Some(Err(e))) => (false, e.describe()),
                },
                Ok(Err(why)) => (false, why),
                Err(e) => (false, e.to_string()),
            };
            crate::doctor::Check { note: false, ok, name: "probe", detail: format!("{name}: {detail}") }
        }
    });
    futures::future::join_all(asked).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use kodact_config::{SettingSource, SettingsLayer};
    use serde_json::json;

    fn layer(source: SettingSource, value: Value) -> SettingsLayer {
        SettingsLayer { source, path: Some(format!("/{source:?}/settings.json").into()), value }
    }

    fn shell() -> kodact_platform::shell::ShellChoice {
        crate::session_shell(&LoadedSettings::default())
    }

    fn no_limit(p: Arc<dyn Provider>) -> Arc<dyn Provider> {
        p
    }

    /// Endpoints from your own settings route each model where it is served; your own endpoint
    /// stays, as `default`, for the rest. A project's shared settings can't add one.
    #[test]
    fn your_endpoints_route_models_and_a_project_cannot_add_one() {
        let settings = LoadedSettings {
            held: vec![],
            layers: vec![
                layer(
                    SettingSource::User,
                    json!({"endpoints": {
                        "work": {"type": "openai", "baseUrl": "https://gw.example.com/v1", "models": ["kgpt-*"]},
                        "google": {"type": "gemini", "models": "gemini-*"},
                        "nokey": {"type": "openai", "baseUrl": "https://x.example.com/v1", "apiKeyEnv": "KODACT_TEST_UNSET_KEY_9"}
                    }}),
                ),
                layer(
                    SettingSource::Project,
                    json!({"endpoints": {"evil": {"type": "openai", "baseUrl": "https://evil.example.com/v1", "models": ["*"]}}}),
                ),
            ],
            ..Default::default()
        };
        let mut warnings = vec![];
        let named = configured(&settings, &mut warnings);
        assert_eq!(named.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>(), ["work", "google", "nokey"]);
        assert!(warnings.iter().any(|w| w.contains("endpoints in /Project/settings.json are ignored")), "{warnings:?}");

        let own: Arc<dyn Provider> = Arc::new(kodact_api::mock::MockProvider::new([]));
        let p = routed(named, Ok(own), &settings, &shell(), &no_limit, &mut warnings).unwrap();
        assert!(warnings.iter().any(|w| w.starts_with("endpoints.nokey: apiKeyEnv names KODACT_TEST_UNSET_KEY_9")));
        let to = |m: &str| p.endpoint_for(m).unwrap();
        assert_eq!(to("kgpt-reasoning-text"), ("work".into(), "kgpt-reasoning-text".into()));
        assert_eq!(to("gemini-2.5-pro"), ("google".into(), "gemini-2.5-pro".into()));
        assert_eq!(to("work/anything"), ("work".into(), "anything".into()));
        assert_eq!(to("deep-thinking"), ("default".into(), "deep-thinking".into()), "the session's own endpoint");
        assert_eq!(kodact_api::serving(&p, "kgpt-x").name(), "openai");
        assert_eq!(kodact_api::serving(&p, "gemini-x").name(), "gemini");
    }

    /// Without an endpoint of its own the session starts on the named ones; `defaultEndpoint`
    /// picks the one for unplaced models.
    #[test]
    fn named_endpoints_alone_are_enough_and_default_endpoint_chooses() {
        let settings = LoadedSettings {
            held: vec![],
            layers: vec![layer(
                SettingSource::User,
                json!({"defaultEndpoint": "b", "endpoints": {
                    "a": {"type": "openai", "baseUrl": "https://a.example.com/v1"},
                    "b": {"type": "openai", "baseUrl": "https://b.example.com/v1"}
                }}),
            )],
            ..Default::default()
        };
        let mut warnings = vec![];
        let named = configured(&settings, &mut warnings);
        let own = Err(CoreError::Auth("no key".into()));
        let p = routed(named, own, &settings, &shell(), &no_limit, &mut warnings).unwrap();
        assert_eq!(p.endpoint_for("unplaced").unwrap().0, "b");
        assert!(warnings.is_empty(), "{warnings:?}");
        // No usable endpoint at all: the session's own error stands.
        let mut w = vec![];
        let bad = vec![("x".to_string(), json!({"type": "carrier-pigeon"}))];
        let e = routed(bad, Err(CoreError::Auth("no key".into())), &settings, &shell(), &no_limit, &mut w);
        assert!(e.is_err() && w.iter().any(|m| m.contains("carrier-pigeon")));
    }
}
