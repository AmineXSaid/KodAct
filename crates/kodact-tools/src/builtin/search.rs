//! Web search that KodAct runs itself, for providers without a web-search server tool (any
//! OpenAI-compatible endpoint) or when settings pick one: Brave or Tavily with your key, a
//! SearXNG instance, or DuckDuckGo's HTML pages, which need no key.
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
    /// `https://html.duckduckgo.com/html/`, then `https://lite.duckduckgo.com/lite/`: no key, but
    /// either may refuse automated queries.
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
            SearchEngine::DuckDuckGo => "https://html.duckduckgo.com/html/",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Searcher {
    pub engine: SearchEngine,
    /// The endpoint, when not the engine's own (required for SearXNG). For DuckDuckGo, the base its
    /// two pages are under: `<url>/html/` and `<url>/lite/`.
    pub url: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Hit {
    pub title: String,
    pub url: String,
    pub snippet: String,
}

const MAX_HITS: usize = 10;

/// How long to wait before asking DuckDuckGo again when both its pages refused: it refuses
/// queries that come close together (HTTP 202, an empty page, a reset connection), and answers
/// the same query a few seconds later.
const DDG_PAUSE: Duration = Duration::from_secs(3);

/// What one of DuckDuckGo's pages answered.
enum DdgAnswer {
    Hits(Vec<Hit>),
    /// The page says it found nothing.
    NoResults,
    /// No results page at all: a refusal, a challenge, a failed request. Why, for the error.
    Refused(String),
}

impl Searcher {
    /// Pick the engine from `webSearch.provider` (`brave`, `tavily`, `searxng`, `duckduckgo`) or,
    /// with none named, SearXNG when `webSearch.url` is set, else from the keys set: Tavily, then
    /// Brave, else DuckDuckGo. `env` reads a variable (the process environment in use).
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
            // An address with no engine named is a SearXNG instance. The keys in the environment are
            // for their own services: they were sent to that address.
            None if url.is_some() => SearchEngine::Searxng,
            None => match (tavily(), brave()) {
                (Some(key), _) => SearchEngine::Tavily { key },
                (None, Some(key)) => SearchEngine::Brave { key },
                _ => SearchEngine::DuckDuckGo,
            },
        };
        if let Some(u) = url.filter(|u| !u.starts_with("http://") && !u.starts_with("https://")) {
            return Err(format!("webSearch.url {u:?} must start with http:// or https://"));
        }
        Ok(Searcher { engine, url: url.map(str::to_string) })
    }

    /// The results as text for the model, or why there are none. A query with quoted phrases or
    /// operators that finds nothing is asked again once without them, and the results say so:
    /// exact phrases copied from an error message or a file often match no page, while their words do.
    pub async fn search(&self, query: &str, allowed: &[String], blocked: &[String]) -> Result<String, String> {
        let hits = self.hits(query, allowed, blocked).await?;
        if !hits.is_empty() {
            return Ok(render(&hits));
        }
        let on = if allowed.is_empty() { String::new() } else { format!(" on {}", allowed.join(", ")) };
        if let Some(loose) = loosened(query) {
            let hits = self.hits(&loose, allowed, blocked).await?;
            if !hits.is_empty() {
                return Ok(format!(
                    "No results for the exact query; these are for its words without quotes or operators: {loose}\n\n{}",
                    render(&hits)
                ));
            }
            return Err(format!(
                "no results from {}{on}, also without quotes or operators ({loose})",
                self.engine.name()
            ));
        }
        Err(format!("no results from {}{on}", self.engine.name()))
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
                    body["include_domains"] = json!(allowed.iter().map(|d| split_site(d).0).collect::<Vec<_>>());
                }
                // A site's section (`docs.rs/tokio`) is left out below, not the whole site.
                let whole: Vec<&String> = blocked.iter().filter(|d| !d.contains('/')).collect();
                if !whole.is_empty() {
                    body["exclude_domains"] = json!(whole);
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
            SearchEngine::DuckDuckGo => self.duckduckgo(&client, &scoped).await?,
        };
        Ok(filter(hits, allowed, blocked))
    }

    /// DuckDuckGo's HTML page, then its lite page when that one refuses, then both again once
    /// after a pause. A page that says it found nothing is an answer, not a refusal.
    async fn duckduckgo(&self, client: &reqwest::Client, query: &str) -> Result<Vec<Hit>, String> {
        let pages = match &self.url {
            Some(base) => {
                let base = base.trim_end_matches('/');
                [format!("{base}/html/"), format!("{base}/lite/")]
            }
            None => [self.engine.default_url().to_string(), "https://lite.duckduckgo.com/lite/".to_string()],
        };
        let mut why = Vec::new();
        for round in 0..2 {
            if round > 0 {
                tokio::time::sleep(DDG_PAUSE).await;
            }
            for (i, url) in pages.iter().enumerate() {
                match ddg_page(client, url, query, i == 0).await {
                    DdgAnswer::Hits(hits) => return Ok(hits),
                    DdgAnswer::NoResults => return Ok(Vec::new()),
                    DdgAnswer::Refused(w) if !why.contains(&w) => why.push(w),
                    DdgAnswer::Refused(_) => {}
                }
            }
        }
        Err(format!(
            "DuckDuckGo refused the query ({}). Set KODACT_TAVILY_API_KEY or KODACT_BRAVE_API_KEY, or \
             webSearch.url to a SearXNG instance, for a search API",
            why.join("; ")
        ))
    }
}

async fn ddg_page(client: &reqwest::Client, url: &str, query: &str, html: bool) -> DdgAnswer {
    let page = if html { "html" } else { "lite" };
    let resp = match client
        .post(url)
        .header("accept", "text/html,*/*;q=0.8")
        .header("accept-language", "en-US,en;q=0.9")
        .form(&[("q", query)])
        .send()
        .await
    {
        Ok(r) => r,
        Err(e) => return DdgAnswer::Refused(format!("{page} page: {e}")),
    };
    let status = resp.status();
    let text = match resp.text().await {
        Ok(t) => t,
        Err(e) => return DdgAnswer::Refused(format!("{page} page: {e}")),
    };
    let hits = if html { parse_duckduckgo_html(&text) } else { parse_duckduckgo(&text) };
    if !hits.is_empty() {
        return DdgAnswer::Hits(hits);
    }
    if !status.is_success() || status == reqwest::StatusCode::ACCEPTED || text.contains("anomaly") {
        return DdgAnswer::Refused(format!("{page} page: HTTP {status}"));
    }
    // The HTML page marks an empty search; without the mark, an empty page is a refusal. The lite
    // page has no such mark, so its empty 200 stands as no results.
    if html && !text.contains("no-results") {
        return DdgAnswer::Refused(format!("{page} page: no results page"));
    }
    DdgAnswer::NoResults
}

/// The query without quoted phrases' quotes and without boolean operators or exclusions, when
/// that changes it: what a search with no exact match is asked again as. `site:` terms stay.
fn loosened(query: &str) -> Option<String> {
    let words: Vec<&str> = query
        .split(|c: char| c.is_whitespace() || c == '"')
        .filter(|w| !w.is_empty() && !matches!(*w, "OR" | "AND" | "|") && !w.starts_with('-'))
        .collect();
    let loose = words.join(" ");
    let same = query.split_whitespace().collect::<Vec<_>>().join(" ");
    (!loose.is_empty() && loose != same).then_some(loose)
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
        .map(|r| Hit {
            title: crate::html::strip_tags(&s(r, title)),
            url: s(r, url),
            snippet: crate::html::strip_tags(&s(r, snippet)),
        })
        .filter(|h| h.url.starts_with("http://") || h.url.starts_with("https://"))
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

/// `docs.rs/tokio` as its host and path.
fn split_site(site: &str) -> (&str, &str) {
    site.split_once('/').unwrap_or((site, ""))
}

/// `url` is on `site`: its domain or one under it, and in its section when it names one.
fn on(url: &str, site: &str) -> bool {
    let Ok(u) = reqwest::Url::parse(url) else { return false };
    let (domain, path) = split_site(site);
    under(&u.host_str().unwrap_or_default().to_ascii_lowercase(), domain)
        && u.path().trim_start_matches('/').starts_with(path)
}

static DDG_HTML_BLOCK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"<div class="result [^"]*""#).expect("regex"));
static DDG_HTML_LINK: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?s)<a[^>]*class="result__a"[^>]*href="([^"]+)"[^>]*>(.*?)</a>"#).expect("regex"));
static DDG_HTML_SNIPPET: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?s)<a[^>]*class="result__snippet"[^>]*>(.*?)</a>"#).expect("regex"));

/// The HTML page's results, one block each (title link, then snippet). Ads are left out; a link
/// through DuckDuckGo's redirect (`//duckduckgo.com/l/?uddg=<url>`) is read as the page it names.
fn parse_duckduckgo_html(page: &str) -> Vec<Hit> {
    let starts: Vec<usize> = DDG_HTML_BLOCK.find_iter(page).map(|m| m.start()).collect();
    let mut hits = Vec::new();
    for (i, &start) in starts.iter().enumerate() {
        let block = &page[start..starts.get(i + 1).copied().unwrap_or(page.len())];
        let head = block.split('>').next().unwrap_or_default();
        if head.contains("result--ad") {
            continue;
        }
        let Some(link) = DDG_HTML_LINK.captures(block) else { continue };
        let mut url = crate::html::decode_entities(&link[1]);
        if url.contains("duckduckgo.com/l/?") {
            let full = if url.starts_with("//") { format!("https:{url}") } else { url.clone() };
            if let Some(target) = reqwest::Url::parse(&full)
                .ok()
                .and_then(|u| u.query_pairs().find(|(k, _)| k == "uddg").map(|(_, v)| v.into_owned()))
            {
                url = target;
            }
        }
        if url.contains("duckduckgo.com/y.js") || !url.starts_with("http") {
            continue;
        }
        let snippet = DDG_HTML_SNIPPET.captures(block).map(|c| crate::html::strip_tags(&c[1])).unwrap_or_default();
        hits.push(Hit { title: crate::html::strip_tags(&link[2]), url, snippet });
    }
    hits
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
            (allowed.is_empty() || allowed.iter().any(|d| on(&h.url, d)))
                && !blocked.iter().any(|d| on(&h.url, d))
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
        // A key is never sent to the SearXNG instance the settings name.
        assert_eq!(Searcher::choose(None, Some("http://s"), both).unwrap().engine, SearchEngine::Searxng);
        assert!(Searcher::choose(None, Some("localhost:8080"), none).unwrap_err().contains("http://"));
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
    fn duckduckgo_html_results_are_read_ads_left_out_and_redirects_followed() {
        // Cut down from html.duckduckgo.com's page (2026-12-23): one block per result.
        let page = r#"<div id="links" class="results">
            <div class="result results_links results_links_deep result--ad ">
              <h2 class="result__title"><a rel="nofollow" class="result__a" href="https://duckduckgo.com/y.js?ad=1">Ad</a></h2>
              <a class="result__snippet" href="https://duckduckgo.com/y.js?ad=1">Buy now</a></div>
            <div class="result results_links results_links_deep web-result ">
              <h2 class="result__title"><a rel="nofollow" class="result__a" href="https://serde.rs/">Overview · Serde</a></h2>
              <a class="result__url" href="https://serde.rs/">serde.rs</a>
              <a class="result__snippet" href="https://serde.rs/"><b>Serde</b> is a library &amp; Serde&#x27;s traits.</a></div>
            <div class="result results_links results_links_deep web-result ">
              <h2 class="result__title"><a rel="nofollow" class="result__a" href="//duckduckgo.com/l/?uddg=https%3A%2F%2Fdocs.rs%2Fserde%2F&amp;rut=abc">serde - Rust</a></h2>
            </div></div>"#;
        let hits = parse_duckduckgo_html(page);
        assert_eq!(
            hits.iter().map(|h| h.url.as_str()).collect::<Vec<_>>(),
            ["https://serde.rs/", "https://docs.rs/serde/"]
        );
        assert_eq!(hits[0].title, "Overview · Serde");
        assert_eq!(hits[0].snippet, "Serde is a library & Serde's traits.");
        assert_eq!(hits[1].snippet, "", "a result without a snippet takes none from the next");
    }

    #[test]
    fn a_query_is_loosened_only_when_it_has_quotes_or_operators() {
        assert_eq!(loosened(r#""exact phrase" serde"#).as_deref(), Some("exact phrase serde"));
        assert_eq!(loosened("tokio OR async-std -tutorial").as_deref(), Some("tokio async-std"));
        assert_eq!(loosened("rust serde site:docs.rs"), None, "nothing to loosen: site: stays");
        assert_eq!(loosened("plain words"), None);
        assert_eq!(loosened(r#""""#), None);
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
