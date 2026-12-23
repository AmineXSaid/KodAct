//! WebFetch and WebSearch.
//!
//! WebFetch downloads a page, turns HTML into Markdown and, when a backend
//! is attached, has a small model answer the call's `prompt` from the page.
//! That keeps whole pages out of the main context (GOALS pillar 1).
//! WebSearch delegates to the backend (the provider's web-search server
//! tool). Both go through permissions (`WebFetch(domain:...)` rules).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use kodact_permissions::Subject;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use super::str_arg;
use crate::{fit_output, Tool, ToolContext, ToolOutput, INTERRUPTED};

/// What the web tools need from a model provider.
#[async_trait::async_trait]
pub trait WebBackend: Send + Sync {
    /// Answer `prompt` from `content` (fetched from `url`) with a small, fast model.
    async fn summarize(
        &self,
        url: &str,
        content: &str,
        prompt: &str,
        cancel: &CancellationToken,
    ) -> Result<String, String>;
    /// Whether [`WebBackend::search`] works with this provider.
    fn can_search(&self) -> bool;
    async fn search(
        &self,
        query: &str,
        allowed: &[String],
        blocked: &[String],
        cancel: &CancellationToken,
    ) -> Result<String, String>;
}

const MAX_BYTES: usize = 10 * 1024 * 1024;
const KEEP_CHARS: usize = 50_000;
const SUMMARIZE_CHARS: usize = 100_000;

/// 100000 -> "100,000".
fn group(n: usize) -> String {
    let d = n.to_string();
    let mut out = String::new();
    for (i, c) in d.chars().enumerate() {
        if i > 0 && (d.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}
const CACHE_FOR: Duration = Duration::from_secs(15 * 60);
/// How much of an error response's body a failed fetch quotes.
const ERROR_BODY_BYTES: usize = 2_000;

/// Hosts never fetched: cloud metadata endpoints (SSRF).
fn forbidden_host(host: &str) -> bool {
    host.starts_with("169.254.")
        || host == "metadata.google.internal"
        || host == "metadata"
        || host == "[fd00:ec2::254]"
}

fn same_site(a: &str, b: &str) -> bool {
    a.trim_start_matches("www.") == b.trim_start_matches("www.")
}

pub struct WebFetch {
    pub backend: Option<Arc<dyn WebBackend>>,
    cache: Mutex<HashMap<String, (Instant, String)>>,
}

impl WebFetch {
    pub fn new(backend: Option<Arc<dyn WebBackend>>) -> Self {
        WebFetch { backend, cache: Mutex::new(HashMap::new()) }
    }

    /// The page as Markdown (or plain text), or a message explaining why not.
    async fn fetch(&self, url: &reqwest::Url) -> Result<String, String> {
        if let Some((at, md)) = self.cache.lock().unwrap().get(url.as_str()) {
            if at.elapsed() < CACHE_FOR {
                return Ok(md.clone());
            }
        }
        let origin = url.host_str().unwrap_or_default().to_string();
        let policy = reqwest::redirect::Policy::custom(move |attempt| {
            let host = attempt.url().host_str().unwrap_or_default().to_string();
            if attempt.previous().len() >= 10 {
                attempt.error("too many redirects")
            } else if same_site(&host, &origin) && !forbidden_host(&host) {
                attempt.follow()
            } else {
                attempt.stop()
            }
        });
        let client = reqwest::Client::builder()
            .redirect(policy)
            .connect_timeout(Duration::from_secs(20))
            .timeout(Duration::from_secs(60))
            .user_agent(concat!("KodAct/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|e| e.to_string())?;
        let resp = client
            .get(url.clone())
            .header("accept", "text/markdown, text/html;q=0.9, text/plain;q=0.8, */*;q=0.5")
            .send()
            .await
            .map_err(|e| fetch_failure(url, &e))?;
        let status = resp.status();
        if status.is_redirection() {
            let to = resp.headers().get("location").and_then(|v| v.to_str().ok()).unwrap_or("?");
            let to = url.join(to).map(|u| u.to_string()).unwrap_or(to.to_string());
            return Err(format!(
                "{url} redirects to a different host: {to}\nFetch that URL instead (it needs its own permission)."
            ));
        }
        if !status.is_success() {
            // The page an error comes with often says why (a missing parameter, a rate limit, a
            // moved API): its first lines, never the whole of it.
            let mut body: Vec<u8> = vec![];
            let mut stream = resp.bytes_stream();
            use futures::StreamExt;
            while let Some(Ok(chunk)) = stream.next().await {
                body.extend_from_slice(&chunk);
                if body.len() >= ERROR_BODY_BYTES {
                    break;
                }
            }
            let text: String = String::from_utf8_lossy(&body).chars().take(ERROR_BODY_BYTES).collect();
            let text = text.trim();
            return Err(if text.is_empty() {
                format!("{url} returned HTTP {status}.")
            } else {
                format!("{url} returned HTTP {status}. The response began:\n{text}")
            });
        }
        let ctype = resp.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or("").to_ascii_lowercase();
        let final_url = resp.url().to_string();
        let mut body: Vec<u8> = vec![];
        let mut stream = resp.bytes_stream();
        use futures::StreamExt;
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|e| format!("Reading {url} failed: {e}"))?;
            if body.len() + chunk.len() > MAX_BYTES {
                return Err(format!("{url} is larger than {} MB; not fetched.", MAX_BYTES / (1024 * 1024)));
            }
            body.extend_from_slice(&chunk);
        }
        // A PDF is read for its text, not refused: manuals, standards, datasheets and papers are
        // published as PDFs, and the page that replaces one is somebody's summary of it. Some
        // servers send a PDF as `application/octet-stream`, so the bytes decide too.
        if ctype.contains("application/pdf") || body.starts_with(b"%PDF-") {
            let Some(text) = kodact_api::pdf_text::extract(&body) else {
                return Err(format!(
                    "{url} is a PDF whose pages draw no text: a scan or photographs, or fonts with no Unicode \
                     map. Fetching it again won't help. Save it (`curl -o`) and open it with Read, which sends \
                     the pages themselves, or look for an HTML version."
                ));
            };
            let md = format!("(The text of a PDF, page by page. It carries no markup.)\n\n{text}");
            self.cache.lock().unwrap().insert(url.to_string(), (Instant::now(), md.clone()));
            return Ok(md);
        }
        let text = decode(&body, &ctype);
        let textual = ctype.is_empty()
            || ctype.starts_with("text/")
            || ctype.contains("json")
            || ctype.contains("xml")
            || ctype.contains("javascript");
        if !textual {
            return Err(format!("{url} is {ctype}, not text; WebFetch reads text and HTML pages only."));
        }
        let md = if ctype.contains("html") || (ctype.is_empty() && text.trim_start().starts_with('<')) {
            let md = crate::html::to_markdown(&text, Some(&final_url));
            if md.trim().is_empty() && text.to_ascii_lowercase().contains("<script") {
                return Err(format!(
                    "{url} has no text of its own: its page is built by JavaScript, which WebFetch doesn't run. \
                     Fetching it again won't help: look for the same content elsewhere (the site's API, a raw or \
                     printable version, the project's repository)."
                ));
            }
            md
        } else {
            text
        };
        self.cache.lock().unwrap().insert(url.to_string(), (Instant::now(), md.clone()));
        Ok(md)
    }
}

/// A page's text, in the encoding it says it has (the header, a byte order mark, or `<meta charset>`).
/// One that says none and isn't UTF-8 is read as Windows-1252, as browsers do.
fn decode(body: &[u8], ctype: &str) -> String {
    let label = |s: &str| {
        let at = s.find("charset=")? + "charset=".len();
        let name: String = s[at..]
            .trim_start_matches(['"', '\'', ' '])
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || "-_:.".contains(*c))
            .collect();
        encoding_rs::Encoding::for_label(name.as_bytes())
    };
    let head = || String::from_utf8_lossy(&body[..body.len().min(2048)]).to_ascii_lowercase();
    let said = label(ctype).or_else(|| label(&head()));
    let encoding = match said {
        Some(e) => e,
        None if std::str::from_utf8(body).is_ok() => encoding_rs::UTF_8,
        None => encoding_rs::WINDOWS_1252,
    };
    encoding.decode(body).0.into_owned()
}

/// Why a request got no answer, said in words that point at the cause (the proxy, the name, the
/// server), with the transport's own text in brackets. A network failure is not the page's: the
/// model is told that fetching the same URL again won't help.
fn fetch_failure(url: &reqwest::Url, e: &reqwest::Error) -> String {
    let detail = kodact_api_error(e);
    let host = url.host_str().unwrap_or("the host");
    let low = detail.to_lowercase();
    let why = if low.contains("tunnel") || low.contains("proxy") {
        format!(
            "the network proxy refused to connect to {host} ({detail}). The network this session \
             runs in may not allow {host}, or the name may not exist"
        )
    } else if low.contains("dns error")
        || low.contains("failed to lookup address")
        || low.contains("name or service not known")
        || low.contains("nodename nor servname")
    {
        format!("{host} wasn't found: its name didn't resolve ({detail}). Check the spelling, or the network")
    } else if low.contains("connection refused") {
        format!("{host} refused the connection: nothing answers on that port ({detail})")
    } else if e.is_timeout() {
        return format!("Could not fetch {url}: {host} didn't answer in time ({detail}).");
    } else if low.contains("certificate") {
        format!("{host}'s certificate couldn't be verified ({detail})")
    } else {
        return format!("Could not fetch {url}: {detail}");
    };
    format!("Could not reach {url}: {why}. This is the network, not the page: fetching it again won't help.")
}

fn kodact_api_error(e: &reqwest::Error) -> String {
    let mut msg = e.to_string();
    let mut source = std::error::Error::source(e);
    while let Some(s) = source {
        msg = s.to_string();
        source = s.source();
    }
    msg
}

/// Parse and normalize the URL: `http` becomes `https` except for local hosts, and a URL
/// written without a scheme is taken as `https://` (`docs.rs/serde`), or `http://` for a local host
/// (`localhost:8080`).
pub fn normalize_url(raw: &str) -> Result<reqwest::Url, String> {
    let trimmed = raw.trim();
    // A scheme is letters (and `+-.`) right before the first `://`; one inside a path or query isn't.
    let has_scheme = trimmed.find("://").is_some_and(|i| {
        !trimmed[..i].is_empty() && trimmed[..i].chars().all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c))
    });
    let with_scheme = if has_scheme || trimmed.is_empty() { trimmed.to_string() } else { format!("https://{trimmed}") };
    let mut url = reqwest::Url::parse(&with_scheme).map_err(|e| format!("Invalid URL {raw:?}: {e}"))?;
    match url.scheme() {
        "https" if !has_scheme && is_loopback(&url) => {
            let _ = url.set_scheme("http");
        }
        "https" => {}
        "http" => {
            if !is_loopback(&url) {
                let _ = url.set_scheme("https");
            }
        }
        s => return Err(format!("Unsupported URL scheme {s:?}: use http or https.")),
    }
    let host = url.host_str().unwrap_or_default();
    if host.is_empty() || forbidden_host(host) {
        return Err(format!("Fetching {host:?} is not allowed (cloud metadata endpoints are blocked)."));
    }
    Ok(url)
}

/// This machine, by name or address: `localhost`, or a loopback IP (`127.0.0.1`, `[::1]`). A name
/// that only starts like one (`127.evil.example`, `localhost.evil.example`) is a public host.
fn is_loopback(url: &reqwest::Url) -> bool {
    let host = url.host_str().unwrap_or_default();
    host.eq_ignore_ascii_case("localhost")
        || host.parse::<std::net::Ipv4Addr>().is_ok_and(|a| a.is_loopback())
        || host
            .trim_start_matches('[')
            .trim_end_matches(']')
            .parse::<std::net::Ipv6Addr>()
            .is_ok_and(|a| a.is_loopback())
}

#[async_trait::async_trait]
impl Tool for WebFetch {
    fn name(&self) -> &str {
        "WebFetch"
    }

    fn description(&self) -> String {
        "Fetch a web page, or get an answer about it.\n\n\
         - With a `prompt` saying what you need from the page, a small model reads the page and answers, so the \
           whole page does not enter the conversation. Without one, you get the page itself (a long page is cut, and \
           saved in full to a file you can Read or Grep): use that when you need exact text, such as code, flags or \
           a version number.\n\
         - A URL without a scheme is taken as https (http for localhost).\n\
         - HTML is converted to Markdown; plain text and JSON are kept as they are; a PDF is read for its \
           text, page by page, so a manual, standard or paper can be fetched as it is published. http URLs \
           are upgraded to https.\n\
         - A redirect to another host is reported, not followed: fetch the new URL yourself.\n\
         - Results are cached for 15 minutes. Pages larger than 10 MB, and other binary files, are refused.\n\
         - Prefer an MCP tool for a site when one exists (they are named mcp__...)."
            .into()
    }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "url": {"type": "string", "description": "The URL to fetch"},
                "prompt": {"type": "string", "description": "What to find out from the page; omit it to get the page itself"}
            },
            "required": ["url"],
            "additionalProperties": false
        })
    }

    fn permission_subject(&self, input: &Value, _ctx: &ToolContext) -> Subject {
        let url = str_arg(input, "url");
        Subject::Url(normalize_url(url).map(|u| u.to_string()).unwrap_or_else(|_| url.to_string()))
    }

    fn is_concurrency_safe(&self, _input: &Value) -> bool {
        true
    }

    fn validate(&self, input: &Value, _ctx: &ToolContext) -> Result<(), String> {
        crate::validate_required(&self.input_schema(), input)?;
        normalize_url(str_arg(input, "url")).map(|_| ())
    }

    async fn call(&self, input: Value, ctx: &ToolContext) -> ToolOutput {
        let url = match normalize_url(str_arg(&input, "url")) {
            Ok(u) => u,
            Err(e) => return ToolOutput::error(e),
        };
        let prompt = str_arg(&input, "prompt").trim().to_string();
        let started = Instant::now();
        let page = tokio::select! {
            r = self.fetch(&url) => r,
            _ = ctx.cancel.cancelled() => return ToolOutput::error(INTERRUPTED),
        };
        let page = match page {
            Ok(p) => p,
            Err(e) => return ToolOutput::error(e),
        };
        let bytes = page.len();
        let structured = |result: &str| json!({"url": url.as_str(), "bytes": bytes, "durationMs": started.elapsed().as_millis() as u64, "result": result});
        if let (Some(b), false) = (&self.backend, prompt.is_empty()) {
            let cut: String = page.chars().take(SUMMARIZE_CHARS).collect();
            match b.summarize(url.as_str(), &cut, &prompt, &ctx.cancel).await {
                Ok(answer) => {
                    // A page longer than the summarizer reads: say so, and where the whole page
                    // is, so a missing answer isn't taken for one the page doesn't have.
                    let answer = if cut.len() < page.len() {
                        let id = if ctx.tool_use_id.is_empty() { "page" } else { ctx.tool_use_id.as_str() };
                        let whole = crate::util::spill_text(ctx.spill_dir.as_deref(), &format!("{id}-page.txt"), &page);
                        let place = whole
                            .map(|p| {
                                format!(
                                    " The whole page is saved at {}: Grep it for what this answer lacks.",
                                    p.display()
                                )
                            })
                            .unwrap_or_else(|| " Fetch it without a prompt to get the page itself.".into());
                        format!(
                            "{answer}\n\n[Answered from the first {} of the page's {} characters; the rest wasn't read.{place}]",
                            group(cut.chars().count()),
                            group(page.chars().count())
                        )
                    } else {
                        answer
                    };
                    return ToolOutput::text(answer.clone()).with_structured(structured(&answer));
                }
                Err(e) => tracing::warn!(error = %e, "WebFetch summary failed; returning the page"),
            }
        }
        let text = fit_output(ctx, &page, KEEP_CHARS, "page");
        ToolOutput::text(text.clone()).with_structured(structured(&text))
    }
}

pub struct WebSearch {
    pub backend: Arc<dyn WebBackend>,
}

#[async_trait::async_trait]
impl Tool for WebSearch {
    fn name(&self) -> &str {
        "WebSearch"
    }

    fn description(&self) -> String {
        "Search the web, for information newer than your training or outside the repository.\n\n\
         - Returns results with titles and URLs; read a page further with WebFetch.\n\
         - `allowed_domains` / `blocked_domains` limit which sites results come from.\n\
         - Cite the URLs you rely on in your answer."
            .into()
    }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "query": {"type": "string", "minLength": 2, "description": "The search query"},
                "allowed_domains": {"type": "array", "items": {"type": "string"}, "description": "Only these domains"},
                "blocked_domains": {"type": "array", "items": {"type": "string"}, "description": "Never these domains"}
            },
            "required": ["query"],
            "additionalProperties": false
        })
    }

    fn is_concurrency_safe(&self, _input: &Value) -> bool {
        true
    }

    async fn call(&self, input: Value, ctx: &ToolContext) -> ToolOutput {
        let list = |k: &str| -> Vec<String> {
            input
                .get(k)
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter().filter_map(Value::as_str).flat_map(|s| s.split([',', ' '])).filter_map(site).collect()
                })
                .unwrap_or_default()
        };
        let query = str_arg(&input, "query").trim().to_string();
        if query.len() < 2 {
            return ToolOutput::error("The query must have at least 2 characters.");
        }
        match self.backend.search(&query, &list("allowed_domains"), &list("blocked_domains"), &ctx.cancel).await {
            Ok(text) => ToolOutput::text(format!("Web search results for \"{query}\":\n\n{text}"))
                .with_structured(json!({"query": query})),
            Err(e) => ToolOutput::error(format!("Web search failed: {e}")),
        }
    }
}

/// A site as models write one (`https://docs.rs/`, `*.docs.rs`, `docs.rs/tokio`) as search engines take
/// it: `docs.rs`, `docs.rs/tokio`. `https://docs.rs` found nothing, and blocked nothing.
fn site(raw: &str) -> Option<String> {
    let s = raw.trim();
    let s = s.split_once("://").map_or(s, |(_, rest)| rest);
    let s = s.trim_start_matches("*.").trim_start_matches('.').trim_end_matches("/*").trim_end_matches('/');
    let (host, path) = s.split_once('/').map_or((s, ""), |(h, p)| (h, p));
    let host = host.split(':').next().unwrap_or_default().to_ascii_lowercase();
    match (host.is_empty(), path) {
        (true, _) => None,
        (_, "") => Some(host),
        (_, p) => Some(format!("{host}/{p}")),
    }
}

#[cfg(test)]
mod tests {
    /// Behind a TLS-inspecting proxy (a company's Zscaler, a sandbox's egress proxy), the proxy's
    /// CA is in the system store or `SSL_CERT_FILE`, not among the built-in roots: WebFetch must
    /// trust it, as curl and Python do. Needs the network, so it runs by hand:
    /// `cargo test -p kodact-tools -- --ignored fetches_https_with_the_system_trust_store`.
    #[tokio::test]
    #[ignore]
    async fn fetches_https_with_the_system_trust_store() {
        let f = WebFetch::new(None);
        // KODACT_TEST_FETCH_URL points it at a server whose CA only SSL_CERT_FILE knows.
        let url = std::env::var("KODACT_TEST_FETCH_URL").unwrap_or_else(|_| "https://example.com/".into());
        let url = reqwest::Url::parse(&url).unwrap();
        let out = f.fetch(&url).await;
        assert!(out.is_ok(), "{out:?}");
    }

    use super::*;

    /// A one-page PDF drawing each line of `lines`; with none, a page that draws nothing, as a
    /// scan's page does once its image is set aside.
    fn pdf_of(lines: &[&str]) -> Vec<u8> {
        use lopdf::{dictionary, Document, Object, Stream};
        let mut doc = Document::with_version("1.5");
        let pages_id = doc.new_object_id();
        let font = doc.add_object(dictionary! {"Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica"});
        let mut drawn = String::new();
        for (i, line) in lines.iter().enumerate() {
            drawn.push_str(&format!("BT /F1 12 Tf 72 {} Td ({line}) Tj ET\n", 720 - i * 16));
        }
        let content = doc.add_object(Stream::new(dictionary! {}, drawn.into_bytes()));
        let page = doc.add_object(dictionary! {
            "Type" => "Page", "Parent" => pages_id, "Contents" => content,
            "Resources" => dictionary! {"Font" => dictionary! {"F1" => font}},
            "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
        });
        doc.objects.insert(
            pages_id,
            Object::Dictionary(dictionary! {"Type" => "Pages", "Kids" => vec![Object::Reference(page)], "Count" => 1}),
        );
        let catalog = doc.add_object(dictionary! {"Type" => "Catalog", "Pages" => pages_id});
        doc.trailer.set("Root", catalog);
        let mut out = vec![];
        doc.save_to(&mut out).unwrap();
        out
    }

    /// Serves `body` once on localhost, as a server that holds a document would.
    fn serve_once(body: Vec<u8>, ctype: &str) -> String {
        use std::io::{BufRead, BufReader, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/manual.pdf", listener.local_addr().unwrap());
        let head = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        std::thread::spawn(move || {
            let (mut sock, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(sock.try_clone().unwrap());
            let mut line = String::new();
            while reader.read_line(&mut line).unwrap_or(0) > 0 {
                if line == "\r\n" {
                    break;
                }
                line.clear();
            }
            sock.write_all(head.as_bytes()).unwrap();
            sock.write_all(&body).unwrap();
            let _ = sock.flush();
        });
        url
    }

    /// A PDF is read for its text. Manuals, standards and datasheets are published as PDFs, and
    /// refusing them sends the model to somebody's summary of the document instead of the
    /// document. A PDF whose pages draw no text says so, and says what to do instead, so the
    /// model neither retries nor treats noise as the answer.
    #[tokio::test]
    async fn a_pdf_is_read_for_its_text_and_one_that_draws_none_says_what_to_do() {
        let d = tempfile::tempdir().unwrap();
        let c = ToolContext::new(&d.path().canonicalize().unwrap());

        let url =
            serve_once(pdf_of(&["BsaI-HFv2 primer design", "Add at least one base 5' of GGTCTC."]), "application/pdf");
        let out = WebFetch::new(None).call(json!({"url": url}), &c).await;
        let t = out.text_content();
        assert!(!out.is_error, "{t}");
        assert!(t.contains("BsaI-HFv2 primer design") && t.contains("GGTCTC"), "the document's own text: {t}");

        // Served as a download rather than as a PDF: the bytes say what it is.
        let url = serve_once(pdf_of(&["Served as octet-stream"]), "application/octet-stream");
        let t = WebFetch::new(None).call(json!({"url": url}), &c).await.text_content();
        assert!(t.contains("Served as octet-stream"), "{t}");

        // Pages that draw nothing: a scan, or fonts with no Unicode map.
        let url = serve_once(pdf_of(&[]), "application/pdf");
        let out = WebFetch::new(None).call(json!({"url": url}), &c).await;
        let t = out.text_content();
        assert!(out.is_error, "{t}");
        assert!(t.contains("draw no text") && t.contains("Read"), "it says what to do instead: {t}");
        assert!(!t.contains("reads text and HTML pages only"), "not refused for its type: {t}");

        // What WebFetch still won't read is unchanged.
        let url = serve_once(vec![0x00, 0x01, 0x02, 0x03], "image/png");
        let t = WebFetch::new(None).call(json!({"url": url}), &c).await.text_content();
        assert!(t.contains("not text"), "{t}");
    }

    #[test]
    fn urls_are_upgraded_and_metadata_hosts_refused() {
        assert_eq!(normalize_url("http://docs.rs/serde").unwrap().as_str(), "https://docs.rs/serde");
        assert_eq!(normalize_url("http://localhost:8080/x").unwrap().scheme(), "http");
        assert!(normalize_url("http://169.254.169.254/latest/meta-data").unwrap_err().contains("not allowed"));
        assert!(normalize_url("file:///etc/passwd").unwrap_err().contains("Unsupported URL scheme"));
        assert!(normalize_url("not a url").is_err());
        // No scheme: https, or http for a local host (a dev server).
        assert_eq!(normalize_url("docs.rs/serde").unwrap().as_str(), "https://docs.rs/serde");
        assert_eq!(normalize_url("localhost:8080/x").unwrap().as_str(), "http://localhost:8080/x");
        assert_eq!(normalize_url("127.0.0.1:3000").unwrap().as_str(), "http://127.0.0.1:3000/");
        // Names that only look local are public hosts: https, written or not.
        assert_eq!(normalize_url("127.evil.example/x").unwrap().scheme(), "https");
        assert_eq!(normalize_url("http://127.evil.example/x").unwrap().scheme(), "https");
        assert_eq!(normalize_url("http://localhost.evil.example/").unwrap().scheme(), "https");
        // A URL in the query isn't the scheme.
        assert_eq!(normalize_url("docs.rs/r?u=http://x").unwrap().as_str(), "https://docs.rs/r?u=http://x");
        assert_eq!(normalize_url("localhost:8080/?u=http://x").unwrap().as_str(), "http://localhost:8080/?u=http://x");
        assert!(same_site("www.example.com", "example.com") && !same_site("evil.com", "example.com"));
    }
}
