//! Which endpoint a request goes to and where its URL and key came from, so
//! an error can name the one variable to fix. Keys are per provider: a
//! Messages key is never sent to an OpenAI-compatible or Gemini endpoint, nor the reverse.

/// The wire protocol of the endpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Backend {
    Messages,
    OpenAi,
    /// Google's Gemini API (`generateContent`), or a gateway speaking it.
    Gemini,
}

/// What supplied the key a request carries. Each is a variable or setting name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum KeyFrom {
    /// No key at all.
    #[default]
    None,
    /// `KODACT_API_KEY` (Messages, `x-api-key`).
    ApiKey,
    /// `KODACT_AUTH_TOKEN` (Messages, `Authorization: Bearer`).
    AuthToken,
    /// Both of the above.
    ApiKeyAndToken,
    /// `KODACT_OPENAI_API_KEY` (OpenAI-compatible, `Authorization: Bearer`).
    OpenAiKey,
    /// `KODACT_GEMINI_API_KEY` (Gemini, `x-goog-api-key` or `Authorization: Bearer`).
    GeminiKey,
    /// A key helper command: `apiKeyHelper`, `openai.apiKeyHelper` or `gemini.apiKeyHelper`.
    Helper(&'static str),
    /// The variable a named endpoint's `apiKeyEnv` gives.
    Variable(&'static str),
    /// A named endpoint without a key: its place in the settings (`endpoints.work`).
    NoneFor(&'static str),
}

/// The endpoint a request went to and where its settings came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Origin {
    pub backend: Backend,
    /// The variable or setting that chose the URL (`KODACT_OPENAI_BASE_URL`,
    /// `openai.baseUrl`, `KODACT_BASE_URL`, `baseUrl`), or `None` for the default host.
    pub url_from: Option<&'static str>,
    pub key_from: KeyFrom,
}

impl Origin {
    /// The name to check when the URL is wrong.
    pub fn url_var(&self) -> &'static str {
        self.url_from.unwrap_or(match self.backend {
            Backend::Messages => "KODACT_BASE_URL",
            Backend::OpenAi => "KODACT_OPENAI_BASE_URL",
            Backend::Gemini => "KODACT_GEMINI_BASE_URL",
        })
    }

    /// `system/init.apiKeySource`: the variable or setting the key came from, or "none".
    pub fn api_key_source(&self) -> &'static str {
        match self.key_from {
            KeyFrom::None => "none",
            KeyFrom::ApiKey | KeyFrom::ApiKeyAndToken => "KODACT_API_KEY",
            KeyFrom::AuthToken => "KODACT_AUTH_TOKEN",
            KeyFrom::OpenAiKey => "KODACT_OPENAI_API_KEY",
            KeyFrom::GeminiKey => "KODACT_GEMINI_API_KEY",
            KeyFrom::Helper(s) | KeyFrom::Variable(s) => s,
            KeyFrom::NoneFor(_) => "none",
        }
    }

    /// For a 401 or 403: which key was refused, and what to change.
    pub fn auth_hint(&self) -> String {
        let what = match (self.backend, self.key_from) {
            (_, KeyFrom::Variable(var)) => {
                format!("The endpoint did not accept the key in {var}: check its value.")
            }
            (_, KeyFrom::NoneFor(place)) => format!(
                "No key was sent: put this endpoint's key in a variable and name it in {place}.apiKeyEnv (or give \
                 a command that prints it in {place}.apiKeyHelper)."
            ),
            (Backend::Gemini, KeyFrom::Helper(s)) if s.starts_with("endpoints.") => format!(
                "The endpoint did not accept the token printed by {s}: run that command yourself and check what it \
                 prints."
            ),
            (Backend::OpenAi, KeyFrom::None) => "No key was sent: set KODACT_OPENAI_API_KEY to this endpoint's key. \
                 KODACT_API_KEY and KODACT_AUTH_TOKEN are never sent to an OpenAI-compatible endpoint."
                .to_string(),
            (Backend::Gemini, KeyFrom::None) => "No key was sent: set KODACT_GEMINI_API_KEY to this endpoint's key \
                 (Google AI Studio: https://aistudio.google.com/apikey). KODACT_API_KEY and KODACT_OPENAI_API_KEY are \
                 never sent to a Gemini endpoint."
                .to_string(),
            (Backend::Gemini, KeyFrom::Helper(_)) => "The endpoint did not accept the token printed by \
                 gemini.apiKeyHelper: run that command yourself and check what it prints (for Vertex AI, `gcloud \
                 auth print-access-token`; the token lasts an hour)."
                .to_string(),
            (Backend::Gemini, _) => "The endpoint did not accept the key in KODACT_GEMINI_API_KEY: check its value. \
                 Google AI Studio takes it as x-goog-api-key, Vertex AI and most gateways as Authorization: Bearer; \
                 gemini.authHeader chooses."
                .to_string(),
            (_, KeyFrom::Helper(s)) => format!(
                "The endpoint did not accept the key printed by {s}: run that command yourself and check what it prints."
            ),
            (Backend::OpenAi, _) => {
                "The endpoint did not accept the key in KODACT_OPENAI_API_KEY: check its value.".to_string()
            }
            (Backend::Messages, KeyFrom::AuthToken) => "The endpoint did not accept the token in KODACT_AUTH_TOKEN \
                 (sent as Authorization: Bearer). If it expects an x-api-key header, set KODACT_API_KEY instead."
                .to_string(),
            (Backend::Messages, KeyFrom::ApiKeyAndToken) => "The endpoint did not accept KODACT_API_KEY (sent as \
                 x-api-key) or KODACT_AUTH_TOKEN (sent as Authorization: Bearer): keep the one it expects and unset \
                 the other."
                .to_string(),
            (Backend::Messages, KeyFrom::None) => {
                "No key was sent: set KODACT_API_KEY (or KODACT_AUTH_TOKEN for a gateway).".to_string()
            }
            (Backend::Messages, _) => "The endpoint did not accept the key in KODACT_API_KEY (sent as x-api-key). If \
                 it is a gateway that expects a bearer token, set KODACT_AUTH_TOKEN instead."
                .to_string(),
        };
        format!("{what} `kodact doctor` shows what is configured.")
    }

    /// For a 404: the model name, or the URL.
    pub fn not_found_hint(&self) -> String {
        match self.backend {
            Backend::OpenAi => format!(
                "Check the model name (--model or KODACT_MODEL) and {}: KodAct adds /chat/completions to it, so it \
                 usually ends in /v1.",
                self.url_var()
            ),
            Backend::Messages => format!("Check the model name (--model or KODACT_MODEL) and {}.", self.url_var()),
            Backend::Gemini => format!(
                "Check the model name (--model or KODACT_MODEL, e.g. gemini-3-flash-preview) and {}: KodAct adds \
                 /models/<model>:streamGenerateContent to it, so it ends in /v1beta for Google AI Studio, or in \
                 /publishers/google for Vertex AI.",
                self.url_var()
            ),
        }
    }

    /// For a failed connection.
    pub fn network_hint(&self) -> String {
        format!("Check {}, your network connection and proxy settings.", self.url_var())
    }
}

/// A URL as it may be shown: no user name, password, query or fragment.
pub fn display_url(u: &str) -> String {
    match reqwest::Url::parse(u) {
        Ok(mut url) => {
            let _ = url.set_username("");
            let _ = url.set_password(None);
            url.set_query(None);
            url.set_fragment(None);
            url.to_string().trim_end_matches('/').to_string()
        }
        Err(_) => u.split(['?', '#']).next().unwrap_or("").to_string(),
    }
}

/// Follow a redirect only within the host the request was meant for (another path, or `http` to
/// `https`). A client drops the `Authorization` header when it is sent to another host, and
/// nothing else: a key in `x-api-key`, `api-key` or a custom header would go along, and so would
/// the conversation. Such a redirect is given back as the answer, which [`crate::ApiError`] explains.
pub fn redirects_within_host() -> reqwest::redirect::Policy {
    reqwest::redirect::Policy::custom(|attempt| {
        let same = attempt.previous().last().is_some_and(|from| within_host(from, attempt.url()));
        if !same {
            attempt.stop()
        } else if attempt.previous().len() > 10 {
            attempt.error("too many redirects")
        } else {
            attempt.follow()
        }
    })
}

/// Is `to` on the host `from` is on (the same port, or `http` moved to `https`)?
pub fn within_host(from: &reqwest::Url, to: &reqwest::Url) -> bool {
    let default_ports = from.port().is_none() && to.port().is_none();
    from.host_str() == to.host_str()
        && match (from.scheme(), to.scheme()) {
            (a, b) if a == b => from.port_or_known_default() == to.port_or_known_default(),
            ("http", "https") => default_ports,
            _ => false,
        }
}

/// Where a redirect that wasn't followed points, shown without its query.
pub fn redirect_target(resp: &reqwest::Response) -> Option<String> {
    let to = resp.status().is_redirection().then(|| resp.headers().get("location"))??.to_str().ok()?;
    Some(display_url(resp.url().join(to).ok()?.as_str()))
}

/// Only `http://` and `https://` URLs with a host.
pub fn parse_base_url(raw: &str) -> Result<reqwest::Url, String> {
    let url = reqwest::Url::parse(raw).map_err(|e| e.to_string())?;
    if !matches!(url.scheme(), "http" | "https") || url.host().is_none() {
        return Err("not an http:// or https:// URL".into());
    }
    Ok(url)
}

/// A host on this machine or a private network, where servers often need no key.
pub fn is_local_url(u: &reqwest::Url) -> bool {
    let Some(host) = u.host_str() else { return false };
    let host = host.trim_start_matches('[').trim_end_matches(']').to_ascii_lowercase();
    match host.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V4(ip)) => ip.is_loopback() || ip.is_private() || ip.is_link_local(),
        Ok(std::net::IpAddr::V6(ip)) => ip.is_loopback() || ip.is_unique_local() || ip.is_unicast_link_local(),
        Err(_) => host == "localhost" || host.ends_with(".localhost"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn o(backend: Backend, key_from: KeyFrom) -> Origin {
        Origin { backend, url_from: None, key_from }
    }

    #[test]
    fn openai_401_hint_names_forge_openai_api_key() {
        let h = o(Backend::OpenAi, KeyFrom::None).auth_hint();
        assert!(h.contains("set KODACT_OPENAI_API_KEY") && h.contains("never sent"), "{h}");
        assert!(!h.starts_with("Check KODACT_API_KEY"));
        let h = o(Backend::OpenAi, KeyFrom::OpenAiKey).auth_hint();
        assert!(h.contains("did not accept the key in KODACT_OPENAI_API_KEY"), "{h}");
        assert!(h.ends_with("`kodact doctor` shows what is configured."));
    }

    #[test]
    fn messages_401_hint_suggests_the_other_header() {
        assert!(o(Backend::Messages, KeyFrom::ApiKey).auth_hint().contains("set KODACT_AUTH_TOKEN instead"));
        assert!(o(Backend::Messages, KeyFrom::AuthToken).auth_hint().contains("set KODACT_API_KEY instead"));
        assert!(o(Backend::Messages, KeyFrom::ApiKeyAndToken).auth_hint().contains("unset the other"));
        assert!(o(Backend::Messages, KeyFrom::Helper("apiKeyHelper")).auth_hint().contains("printed by apiKeyHelper"));
    }

    #[test]
    fn network_and_404_hints_name_the_active_url_variable() {
        let openai = o(Backend::OpenAi, KeyFrom::OpenAiKey);
        assert!(openai.network_hint().contains("KODACT_OPENAI_BASE_URL"));
        assert!(openai.not_found_hint().contains("KODACT_OPENAI_BASE_URL") && openai.not_found_hint().contains("/v1"));
        let set = Origin { url_from: Some("openai.baseUrl"), ..openai };
        assert!(set.network_hint().contains("openai.baseUrl") && !set.network_hint().contains("KODACT_BASE_URL"));
        assert!(o(Backend::Messages, KeyFrom::ApiKey).network_hint().contains("KODACT_BASE_URL"));
    }

    #[test]
    fn local_urls_need_no_key() {
        for u in [
            "http://localhost:11434/v1",
            "http://127.0.0.1:8000/v1",
            "http://[::1]:8080/v1",
            "http://192.168.1.20:8000/v1",
            "http://10.0.0.5/v1",
            "http://ollama.localhost/v1",
            "http://[fd00::1]/v1",
        ] {
            assert!(is_local_url(&parse_base_url(u).unwrap()), "{u}");
        }
        for u in ["https://gw.example.com/v1", "http://8.8.8.8/v1"] {
            assert!(!is_local_url(&parse_base_url(u).unwrap()), "{u}");
        }
        assert!(parse_base_url("gw.example.com/v1").is_err());
        assert!(parse_base_url("ftp://gw.example.com").is_err());
    }

    #[test]
    fn a_redirect_stays_within_its_host() {
        let ok = |a: &str, b: &str| within_host(&parse_base_url(a).unwrap(), &parse_base_url(b).unwrap());
        assert!(ok("https://gw.example.com/v1", "https://gw.example.com/v2/"));
        assert!(ok("http://gw.example.com/v1", "https://gw.example.com/v1"));
        assert!(!ok("https://gw.example.com/v1", "http://gw.example.com/v1"), "never down to http");
        assert!(!ok("https://gw.example.com/v1", "https://evil.example.com/v1"));
        assert!(!ok("http://127.0.0.1:8000/v1", "http://127.0.0.1:9000/v1"));
        assert!(!ok("http://127.0.0.1:8000/v1", "https://127.0.0.1/v1"));
    }

    #[test]
    fn display_url_hides_userinfo_and_query() {
        assert_eq!(display_url("https://u:p@gw.example.com/v1/models?key=x#f"), "https://gw.example.com/v1/models");
    }

    #[test]
    fn api_key_source_labels() {
        assert_eq!(o(Backend::OpenAi, KeyFrom::None).api_key_source(), "none");
        assert_eq!(o(Backend::OpenAi, KeyFrom::OpenAiKey).api_key_source(), "KODACT_OPENAI_API_KEY");
        assert_eq!(o(Backend::Messages, KeyFrom::AuthToken).api_key_source(), "KODACT_AUTH_TOKEN");
        assert_eq!(o(Backend::Messages, KeyFrom::Helper("apiKeyHelper")).api_key_source(), "apiKeyHelper");
    }
}
