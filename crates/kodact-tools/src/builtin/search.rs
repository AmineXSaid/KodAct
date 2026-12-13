//! Web search that KodAct runs itself, for providers without a web-search server tool (any
//! OpenAI-compatible endpoint) or when settings pick one: Brave or Tavily with your key, a
//! SearXNG instance, or DuckDuckGo's lite page, which needs no key.
//!
//! The results go to the model as a list (title, URL, snippet), with no model call in between:
//! the model reads further with WebFetch.

use std::sync::LazyLock;
use std::time::Duration;

use regex::Regex;
use serde_json::{json, Value};

/// Where searches go.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SearchEngine {
    /// `https://api.search.brave.com`, key in `KODACT_BRAVE_API_KEY` (or `BRAVE_API_KEY`).
    Brave { key: String },
    /// `https://api.tavily.com`, key in `KODACT_TAVILY_API_KEY` (or `TAVILY_API_KEY`).
    Tavily { key: String },
    /// A SearXNG instance with its JSON format on (`webSearch.url`).
    Searxng,
    /// `https://lite.duckduckgo.com/lite/`: no key, but it may refuse automated queries.
    DuckDuckGo,
}

impl SearchEngine {
    pub fn name(&self) -> &'static str {
        match self {
            SearchEngine::Brave { .. } => "brave",
            SearchEngine::Tavily { .. } => "tavily",
            SearchEngine::Searxng => "searxng",
            SearchEngine::DuckDuckGo => "duckduckgo",
        }
    }

    fn default_url(&self) -> &'static str {
        match self {
            SearchEngine::Brave { .. } => "https://api.search.brave.com/res/v1/web/search",
            SearchEngine::Tavily { .. } => "https://api.tavily.com/search",
            SearchEngine::Searxng => "",
            SearchEngine::DuckDuckGo => "https://lite.duckduckgo.com/lite/",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Searcher {
    pub engine: SearchEngine,
    /// The endpoint, when not the engine's own (required for SearXNG).
    pub url: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Hit {
    pub title: String,
    pub url: String,
    pub snippet: String,
}

const MAX_HITS: usize = 10;

impl Searcher {
    /// Pick the engine from `webSearch.provider` (`brave`, `tavily`, `searxng`, `duckduckgo`) or,
    /// with none named, from the keys set: Tavily, then Brave, then SearXNG when `webSearch.url`
    /// is set, else DuckDuckGo. `env` reads a variable (the process environment in use).
    pub fn choose(
        named: Option<&str>,
        url: Option<&str>,
        env: impl Fn(&str) -> Option<String>,
    ) -> Result<Searcher, String> {
        let key = |k: &str, alt: &str| env(k).or_else(|| env(alt)).filter(|v| !v.trim().is_empty());
        let tavily = || key("KODACT_TAVILY_API_KEY", "TAVILY_API_KEY");
        let brave = || key("KODACT_BRAVE_API_KEY", "BRAVE_API_KEY");
        let engine = match named.map(str::to_ascii_lowercase).as_deref() {
            Some("tavily") => SearchEngine::Tavily {
                key: tavily().ok_or("webSearch.provider is tavily, but KODACT_TAVILY_API_KEY is not set")?,
            },
            Some("brave") => SearchEngine::Brave {
                key: brave().ok_or("webSearch.provider is brave, but KODACT_BRAVE_API_KEY is not set")?,
            },
            Some("searxng") if url.is_none() => {
                return Err("webSearch.provider is searxng, but webSearch.url (the instance) is not set".into())
            }
            Some("searxng") => SearchEngine::Searxng,
            Some("duckduckgo") => SearchEngine::DuckDuckGo,
            Some(other) => {
                return Err(format!(
                    "webSearch.provider {other:?} is unknown: use server, brave, tavily, searxng, duckduckgo or off"
                ))
            }
            None => match (tavily(), brave()) {
                (Some(key), _) => SearchEngine::Tavily { key },
                (None, Some(key)) => SearchEngine::Brave { key },
                _ if url.is_some() => SearchEngine::Searxng,
                _ => SearchEngine::DuckDuckGo,
            },
        };
        Ok(Searcher { engine, url: url.map(str::to_string) })
    }

    /// The results as text for the model, or why there are none.
    pub async fn search(&self, query: &str, allowed: &[String], blocked: &[String]) -> Result<String, String> {
        let hits = self.hits(query, allowed, blocked).await?;
        if hits.is_empty() {
            return Err(format!("no results from {}", self.engine.name()));
        }
        Ok(render(&hits))
    }

    async fn hits(&self, query: &str, allowed: &[String], blocked: &[String]) -> Result<Vec<Hit>, String> {
        let url = self.url.clone().unwrap_or_else(|| self.engine.default_url().to_string());
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(15))
            .timeout(Duration::from_secs(30))
            .user_agent(concat!("Mozilla/5.0 (compatible; KodAct/", env!("CARGO_PKG_VERSION"), ")"))
            .build()
            .map_err(|e| e.to_string())?;
        // Engines without domain filters get `site:` terms, and every list is filtered again.
        let scoped = match allowed {
            [] => query.to_string(),
            [one] => format!("{query} site:{one}"),
            many => format!("{query} ({})", many.iter().map(|d| format!("site:{d}")).collect::<Vec<_>>().join(" OR ")),
        };
        let fail = |e: reqwest::Error| format!("{} search failed: {e}", self.engine.name());
        let hits = match &self.engine {
            SearchEngine::Tavily { key } => {
                let mut body = json!({"query": query, "max_results": MAX_HITS});
                if !allowed.is_empty() {
                    body["include_domains"] = json!(allowed);
                }
                if !blocked.is_empty() {
                    body["exclude_domains"] = json!(blocked);
                }
                let v = json_of(client.post(&url).bearer_auth(key).json(&body).send().await.map_err(fail)?).await?;
                list(&v, "/results", "title", "url", "content")
            }
            SearchEngine::Brave { key } => {
                let req = client
                    .get(&url)
                    .header("X-Subscription-Token", key)
                    .header("accept", "application/json")
                    .query(&[("q", scoped.as_str()), ("count", "10")]);
                let v = json_of(req.send().await.map_err(fail)?).await?;
                list(&v, "/web/results", "title", "url", "description")
            }
            SearchEngine::Searxng => {
                let endpoint = format!("{}/search", url.trim_end_matches('/').trim_end_matches("/search"));
                let req = client.get(endpoint).query(&[("q", scoped.as_str()), ("format", "json")]);
                let v = json_of(req.send().await.map_err(fail)?).await?;
                list(&v, "/results", "title", "url", "content")
            }
            SearchEngine::DuckDuckGo => {
                let resp = client
                    .post(&url)
                    .header("accept", "text/html,*/*;q=0.8")
                    .header("accept-language", "en-US,en;q=0.9")
                    .form(&[("q", scoped.as_str())])
                    .send()
                    .await
                    .map_err(fail)?;
                let status = resp.status();
                let page = resp.text().await.map_err(fail)?;
                let hits = parse_duckduckgo(&page);
                if hits.is_empty() && (!status.is_success() || page.contains("anomaly")) {
                    return Err(format!(
                        "DuckDuckGo refused the query (HTTP {status}). Set KODACT_TAVILY_API_KEY or \
                         KODACT_BRAVE_API_KEY, or webSearch.url to a SearXNG instance, for a search API"
                    ));
                }
                hits
            }
        };
        Ok(filter(hits, allowed, blocked))
    }
}

async fn json_of(resp: reqwest::Response) -> Result<Value, String> {
    let status = resp.status();
    let text = resp.text().await.map_err(|e| e.to_string())?;
    if !status.is_success() {
        let head: String = text.chars().take(300).collect();
        return Err(format!("the search API answered HTTP {status}: {head}"));
    }
    serde_json::from_str(&text).map_err(|e| format!("the search API's answer isn't JSON: {e}"))
}

fn list(v: &Value, at: &str, title: &str, url: &str, snippet: &str) -> Vec<Hit> {
    let s = |r: &Value, k: &str| r.get(k).and_then(Value::as_str).unwrap_or_default().trim().to_string();
    v.pointer(at)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|r| Hit { title: s(r, title), url: s(r, url), snippet: crate::html::strip_tags(&s(r, snippet)) })
        .filter(|h| !h.url.is_empty())
        .collect()
}

static DDG_LINK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?s)<a[^>]*href="([^"]+)"[^>]*class=['"]result-link['"][^>]*>(.*?)</a>"#).expect("regex")
});
static DDG_SNIPPET: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?s)<td[^>]*class=['"]result-snippet['"][^>]*>(.*?)</td>"#).expect("regex"));

/// The lite page's results: links and snippets come in the same order. Ads go through
/// DuckDuckGo's own redirect and are left out.
fn parse_duckduckgo(page: &str) -> Vec<Hit> {
    let snippets: Vec<String> = DDG_SNIPPET.captures_iter(page).map(|c| crate::html::strip_tags(&c[1])).collect();
    DDG_LINK
        .captures_iter(page)
        .enumerate()
        .filter_map(|(i, c)| {
            let url = crate::html::decode_entities(&c[1]);
            if url.contains("duckduckgo.com/y.js") || !url.starts_with("http") {
                return None;
            }
            Some(Hit {
                title: crate::html::strip_tags(&c[2]),
                url,
                snippet: snippets.get(i).cloned().unwrap_or_default(),
            })
        })
        .collect()
}

fn host(url: &str) -> String {
    reqwest::Url::parse(url).ok().and_then(|u| u.host_str().map(str::to_ascii_lowercase)).unwrap_or_default()
}

/// `example.com` matches `example.com` and its subdomains.
fn under(host: &str, domain: &str) -> bool {
    let d = domain.trim().trim_start_matches("www.").to_ascii_lowercase();
    let h = host.trim_start_matches("www.");
    h == d || h.ends_with(&format!(".{d}"))
}

fn filter(hits: Vec<Hit>, allowed: &[String], blocked: &[String]) -> Vec<Hit> {
    let mut seen = std::collections::HashSet::new();
    hits.into_iter()
        .filter(|h| {
            let host = host(&h.url);
            (allowed.is_empty() || allowed.iter().any(|d| under(&host, d)))
                && !blocked.iter().any(|d| under(&host, d))
                && seen.insert(h.url.clone())
        })
        .take(MAX_HITS)
        .collect()
}

fn render(hits: &[Hit]) -> String {
    let mut out = String::new();
    for (i, h) in hits.iter().enumerate() {
        let title = if h.title.is_empty() { &h.url } else { &h.title };
        out.push_str(&format!("{}. [{title}]({})\n", i + 1, h.url));
        if !h.snippet.is_empty() {
            let snippet: String = h.snippet.chars().take(400).collect();
            out.push_str(&format!("   {snippet}\n"));
        }
    }
    out.push_str("\nRead a page with WebFetch before relying on it; cite the URLs you use.");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_engine_follows_the_setting_then_the_keys() {
        let none = |_: &str| None;
        assert_eq!(Searcher::choose(None, None, none).unwrap().engine, SearchEngine::DuckDuckGo);
        assert_eq!(Searcher::choose(None, Some("http://s"), none).unwrap().engine, SearchEngine::Searxng);
        let brave = |k: &str| (k == "BRAVE_API_KEY").then(|| "b".to_string());
        assert_eq!(Searcher::choose(None, None, brave).unwrap().engine, SearchEngine::Brave { key: "b".into() });
        let both = |k: &str| k.starts_with("KODACT_").then(|| k.to_string());
        assert_eq!(Searcher::choose(None, None, both).unwrap().engine.name(), "tavily");
        assert_eq!(Searcher::choose(Some("Brave"), None, both).unwrap().engine.name(), "brave");
        assert!(Searcher::choose(Some("tavily"), None, none).unwrap_err().contains("KODACT_TAVILY_API_KEY"));
        assert!(Searcher::choose(Some("searxng"), None, none).unwrap_err().contains("webSearch.url"));
        assert!(Searcher::choose(Some("bing"), None, none).is_err());
    }

    #[test]
    fn duckduckgo_results_are_read_and_ads_left_out() {
        let page = r#"<tr><td><a rel="nofollow" href="https://duckduckgo.com/y.js?ad=1" class='result-link'>Ad</a></td></tr>
            <tr><td class='result-snippet'>Buy now</td></tr>
            <tr><td><a rel="nofollow" href="https://serde.rs/" class='result-link'>Overview &middot; <b>Serde</b></a></td></tr>
            <tr><td class='result-snippet'>Serde is a framework for <b>serializing</b> &amp; deserializing.</td></tr>"#;
        let hits = parse_duckduckgo(page);
        assert_eq!(hits.len(), 1, "{hits:?}");
        assert_eq!(hits[0].url, "https://serde.rs/");
        assert!(hits[0].title.contains("Serde"));
        // Snippets pair by position, so the ad's snippet doesn't move onto the next result.
        assert_eq!(hits[0].snippet, "Serde is a framework for serializing & deserializing.");
    }

    #[test]
    fn domain_lists_filter_and_duplicates_go() {
        let h = |u: &str| Hit { title: "t".into(), url: u.into(), snippet: String::new() };
        let hits =
            vec![h("https://docs.rs/a"), h("https://www.docs.rs/b"), h("https://evil.com/c"), h("https://docs.rs/a")];
        let kept = filter(hits.clone(), &["docs.rs".into()], &[]);
        assert_eq!(
            kept.iter().map(|h| h.url.as_str()).collect::<Vec<_>>(),
            ["https://docs.rs/a", "https://www.docs.rs/b"]
        );
        assert_eq!(filter(hits, &[], &["docs.rs".into()]).len(), 1);
    }

    /// The keyless fallback against the real DuckDuckGo. Needs the network, so it runs by hand:
    /// `cargo test -p kodact-tools -- --ignored duckduckgo_answers`.
    #[tokio::test]
    #[ignore]
    async fn duckduckgo_answers() {
        let s = Searcher { engine: SearchEngine::DuckDuckGo, url: None };
        // DuckDuckGo may refuse automated queries: then the error says what to set instead.
        match s.search("rust serde", &["docs.rs".into()], &[]).await {
            Ok(text) => assert!(text.contains("https://docs.rs/") && !text.contains("serde.rs/"), "{text}"),
            Err(e) => assert!(e.contains("KODACT_TAVILY_API_KEY") && e.contains("SearXNG"), "{e}"),
        }
    }
}
