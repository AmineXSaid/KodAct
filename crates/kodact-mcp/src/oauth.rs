//! OAuth for remote MCP servers (the MCP authorization spec: OAuth 2.1 with
//! PKCE, protected-resource and authorization-server metadata, dynamic client
//! registration, the `resource` parameter).
//!
//! `kodact mcp login <name>` runs [`login`]: it finds the authorization server
//! from the MCP server's 401, registers KodAct as a client when the server
//! allows it, opens the browser, takes the code on a localhost callback and
//! saves the tokens in `mcp-oauth.json` in the config directory (mode 0600).
//! The HTTP transport then sends the access token and refreshes it when it
//! expires or the server refuses it.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use reqwest::Url;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::Digest;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// The tokens and client saved for one server, keyed by its URL.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Saved {
    pub access_token: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh_token: Option<String>,
    /// Seconds since the epoch; none when the server gave no lifetime.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<u64>,
    pub token_endpoint: String,
    pub client_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_secret: Option<String>,
}

impl Saved {
    /// Expired, or within a minute of it.
    pub fn expired(&self) -> bool {
        self.expires_at.is_some_and(|t| now() + 60 >= t)
    }
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// Where the tokens are kept: `mcp-oauth.json` in the config directory.
pub fn default_store() -> PathBuf {
    kodact_config::config_dir().join("mcp-oauth.json")
}

/// The saved tokens, by server URL.
#[derive(Debug, Clone)]
pub struct Store {
    path: PathBuf,
}

impl Store {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Store { path: path.into() }
    }

    fn all(&self) -> BTreeMap<String, Saved> {
        std::fs::read_to_string(&self.path).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
    }

    pub fn get(&self, url: &str) -> Option<Saved> {
        self.all().remove(url)
    }

    pub fn put(&self, url: &str, saved: Option<Saved>) -> std::io::Result<()> {
        let mut all = self.all();
        match saved {
            Some(s) => {
                all.insert(url.to_string(), s);
            }
            None => {
                all.remove(url);
            }
        }
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let text = serde_json::to_string_pretty(&all).unwrap_or_default();
        let tmp = self.path.with_extension("json.tmp");
        {
            let mut o = std::fs::OpenOptions::new();
            o.write(true).create(true).truncate(true);
            #[cfg(unix)]
            std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
            use std::io::Write;
            o.open(&tmp)?.write_all(text.as_bytes())?;
        }
        std::fs::rename(&tmp, &self.path)
    }
}

/// Read a `WWW-Authenticate` parameter (`resource_metadata`, `scope`).
pub fn challenge_param(header: &str, key: &str) -> Option<String> {
    let lower = header.to_ascii_lowercase();
    let mut from = 0;
    while let Some(i) = lower[from..].find(key) {
        let at = from + i;
        let boundary = at == 0 || matches!(lower.as_bytes()[at - 1], b' ' | b',');
        let rest = header[at + key.len()..].trim_start();
        if let (true, Some(rest)) = (boundary, rest.strip_prefix('=')) {
            let rest = rest.trim_start();
            return Some(match rest.strip_prefix('"') {
                Some(q) => q.split('"').next().unwrap_or("").to_string(),
                None => rest.split([',', ' ']).next().unwrap_or("").to_string(),
            });
        }
        from = at + key.len();
    }
    None
}

/// What the server and its authorization server say about signing in.
#[derive(Debug, Clone, Default)]
pub struct Discovery {
    pub authorization_endpoint: String,
    pub token_endpoint: String,
    pub registration_endpoint: Option<String>,
    pub scope: Option<String>,
}

fn origin(u: &Url) -> String {
    let mut o = format!("{}://{}", u.scheme(), u.host_str().unwrap_or(""));
    if let Some(p) = u.port() {
        o.push_str(&format!(":{p}"));
    }
    o
}

fn path_suffix(u: &Url) -> String {
    let p = u.path().trim_end_matches('/');
    if p.is_empty() {
        String::new()
    } else {
        p.to_string()
    }
}

async fn get_json(client: &reqwest::Client, url: &str) -> Option<Value> {
    let r = client.get(url).header("accept", "application/json").send().await.ok()?;
    if !r.status().is_success() {
        return None;
    }
    r.json::<Value>().await.ok()
}

/// Find where to sign in for the MCP server at `server_url`.
pub async fn discover(client: &reqwest::Client, server_url: &str) -> Result<Discovery, String> {
    let url = Url::parse(server_url).map_err(|e| format!("bad server URL: {e}"))?;
    // The 401 names the resource metadata (and sometimes the scope).
    let challenge = client
        .post(server_url)
        .header("accept", "application/json, text/event-stream")
        .json(&json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {
            "protocolVersion": crate::client::PROTOCOL_VERSION, "capabilities": {},
            "clientInfo": {"name": "kodact", "version": env!("CARGO_PKG_VERSION")}}}))
        .send()
        .await
        .ok()
        .filter(|r| r.status().as_u16() == 401)
        .and_then(|r| r.headers().get("www-authenticate").and_then(|v| v.to_str().ok()).map(str::to_string))
        .unwrap_or_default();
    let mut tried = vec![];
    if let Some(m) = challenge_param(&challenge, "resource_metadata") {
        tried.push(m);
    }
    let base = origin(&url);
    let suffix = path_suffix(&url);
    if !suffix.is_empty() {
        tried.push(format!("{base}/.well-known/oauth-protected-resource{suffix}"));
    }
    tried.push(format!("{base}/.well-known/oauth-protected-resource"));
    let mut resource_meta = None;
    for m in &tried {
        if let Some(v) = get_json(client, m).await {
            resource_meta = Some(v);
            break;
        }
    }
    // Servers from before resource metadata are their own authorization server.
    let issuer = resource_meta
        .as_ref()
        .and_then(|m| m["authorization_servers"].get(0))
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| base.clone());
    let issuer_url = Url::parse(&issuer).map_err(|e| format!("bad authorization server {issuer:?}: {e}"))?;
    let (ib, is) = (origin(&issuer_url), path_suffix(&issuer_url));
    let mut candidates = vec![
        format!("{ib}/.well-known/oauth-authorization-server{is}"),
        format!("{ib}/.well-known/openid-configuration{is}"),
    ];
    if !is.is_empty() {
        candidates.push(format!("{ib}{is}/.well-known/openid-configuration"));
    }
    let mut meta = None;
    for c in &candidates {
        if let Some(v) = get_json(client, c).await {
            meta = Some(v);
            break;
        }
    }
    let field = |k: &str| meta.as_ref().and_then(|m| m[k].as_str()).map(str::to_string);
    let scope = challenge_param(&challenge, "scope").or_else(|| {
        let s: Vec<&str> = resource_meta
            .as_ref()
            .and_then(|m| m["scopes_supported"].as_array())
            .map(|a| a.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        (!s.is_empty()).then(|| s.join(" "))
    });
    Ok(Discovery {
        authorization_endpoint: field("authorization_endpoint").unwrap_or_else(|| format!("{ib}/authorize")),
        token_endpoint: field("token_endpoint").unwrap_or_else(|| format!("{ib}/token")),
        registration_endpoint: field("registration_endpoint")
            .or_else(|| meta.is_none().then(|| format!("{ib}/register"))),
        scope,
    })
}

/// How [`login`] gets the person to the sign-in page.
pub struct LoginOptions {
    /// Registered elsewhere; otherwise KodAct registers itself.
    pub client_id: Option<String>,
    /// The localhost port of the callback (0: any free port).
    pub port: u16,
    /// Called with the sign-in URL: open a browser, or print it.
    pub open: Box<dyn Fn(&str) + Send + Sync>,
    /// How long to wait for the person to sign in.
    pub wait: Duration,
}

fn b64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

fn random() -> String {
    format!("{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple())
}

/// Sign in to the MCP server at `server_url` and save its tokens.
pub async fn login(server_url: &str, store: &Store, opts: LoginOptions) -> Result<Saved, String> {
    let client = reqwest::Client::builder().connect_timeout(Duration::from_secs(30)).build().unwrap_or_default();
    let d = discover(&client, server_url).await?;
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", opts.port))
        .await
        .map_err(|e| format!("cannot listen on 127.0.0.1:{} for the sign-in callback: {e}", opts.port))?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let redirect = format!("http://127.0.0.1:{port}/callback");

    let (client_id, client_secret) = match opts.client_id.clone() {
        Some(id) => (id, None),
        None => {
            let Some(reg) = &d.registration_endpoint else {
                return Err("the server doesn't let clients register themselves: pass the client id it gave you \
                            with --client-id"
                    .into());
            };
            let r = client
                .post(reg)
                .json(&json!({
                    "client_name": "KodAct",
                    "redirect_uris": [redirect],
                    "grant_types": ["authorization_code", "refresh_token"],
                    "response_types": ["code"],
                    "token_endpoint_auth_method": "none",
                }))
                .send()
                .await
                .map_err(|e| format!("client registration failed: {e}"))?;
            let status = r.status();
            let v: Value = r.json().await.unwrap_or_default();
            let Some(id) = v["client_id"].as_str().filter(|_| status.is_success()) else {
                return Err(format!("client registration failed: HTTP {status} {v}"));
            };
            (id.to_string(), v["client_secret"].as_str().map(str::to_string))
        }
    };

    let verifier = random();
    let challenge = b64(&sha2::Sha256::digest(verifier.as_bytes()));
    let state = uuid::Uuid::new_v4().simple().to_string();
    let mut auth = Url::parse(&d.authorization_endpoint).map_err(|e| format!("bad authorization endpoint: {e}"))?;
    {
        let mut q = auth.query_pairs_mut();
        q.append_pair("response_type", "code")
            .append_pair("client_id", &client_id)
            .append_pair("redirect_uri", &redirect)
            .append_pair("code_challenge", &challenge)
            .append_pair("code_challenge_method", "S256")
            .append_pair("state", &state)
            .append_pair("resource", server_url);
        if let Some(s) = &d.scope {
            q.append_pair("scope", s);
        }
    }
    (opts.open)(auth.as_str());
    let code = tokio::time::timeout(opts.wait, callback(&listener, &state))
        .await
        .map_err(|_| format!("no sign-in within {} minutes", opts.wait.as_secs() / 60))??;

    let mut form = vec![
        ("grant_type", "authorization_code".to_string()),
        ("code", code),
        ("redirect_uri", redirect),
        ("client_id", client_id.clone()),
        ("code_verifier", verifier),
        ("resource", server_url.to_string()),
    ];
    if let Some(s) = &client_secret {
        form.push(("client_secret", s.clone()));
    }
    let saved = token_request(&client, &d.token_endpoint, &form, &client_id, client_secret.clone(), None).await?;
    store.put(server_url, Some(saved.clone())).map_err(|e| format!("cannot save the tokens: {e}"))?;
    Ok(saved)
}

/// Wait for the browser's redirect and take its code.
async fn callback(listener: &tokio::net::TcpListener, state: &str) -> Result<String, String> {
    loop {
        let (mut s, _) = listener.accept().await.map_err(|e| e.to_string())?;
        let mut buf = vec![0u8; 8192];
        let n = s.read(&mut buf).await.unwrap_or(0);
        let head = String::from_utf8_lossy(&buf[..n]).to_string();
        let target = head.split_whitespace().nth(1).unwrap_or("").to_string();
        let Ok(u) = Url::parse(&format!("http://localhost{target}")) else { continue };
        if u.path() != "/callback" {
            let _ = s.write_all(b"HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n").await;
            continue;
        }
        let q: BTreeMap<String, String> = u.query_pairs().map(|(k, v)| (k.into_owned(), v.into_owned())).collect();
        let (ok, page) = match (q.get("code"), q.get("error")) {
            _ if q.get("state").map(String::as_str) != Some(state) => {
                (None, "The sign-in answer didn't match: try again.")
            }
            (Some(c), _) => (Some(c.clone()), "Signed in. You can close this tab and go back to KodAct."),
            (None, Some(_)) => (None, "The sign-in was refused."),
            _ => (None, "The sign-in answer carried no code."),
        };
        let body = format!("<!doctype html><meta charset=utf-8><title>KodAct</title><p>{page}</p>");
        let _ = s
            .write_all(
                format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: text/html; charset=utf-8\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                )
                .as_bytes(),
            )
            .await;
        return match ok {
            Some(c) => Ok(c),
            None => Err(match q.get("error") {
                Some(e) => format!(
                    "the server refused the sign-in: {e} {}",
                    q.get("error_description").cloned().unwrap_or_default()
                ),
                None => page.to_string(),
            }),
        };
    }
}

async fn token_request(
    client: &reqwest::Client,
    endpoint: &str,
    form: &[(&str, String)],
    client_id: &str,
    client_secret: Option<String>,
    old_refresh: Option<String>,
) -> Result<Saved, String> {
    let r = client
        .post(endpoint)
        .header("accept", "application/json")
        .form(form)
        .send()
        .await
        .map_err(|e| format!("token request failed: {e}"))?;
    let status = r.status();
    let v: Value = r.json().await.unwrap_or_default();
    let Some(access) = v["access_token"].as_str().filter(|_| status.is_success()) else {
        return Err(format!("token request failed: HTTP {status} {}", v["error"].as_str().unwrap_or("")));
    };
    Ok(Saved {
        access_token: access.to_string(),
        refresh_token: v["refresh_token"].as_str().map(str::to_string).or(old_refresh),
        expires_at: v["expires_in"].as_u64().map(|s| now() + s),
        token_endpoint: endpoint.to_string(),
        client_id: client_id.to_string(),
        client_secret,
    })
}

/// Trade the refresh token for a new access token, and save it.
pub async fn refresh(client: &reqwest::Client, server_url: &str, saved: &Saved, store: &Store) -> Option<Saved> {
    let rt = saved.refresh_token.clone()?;
    let mut form = vec![
        ("grant_type", "refresh_token".to_string()),
        ("refresh_token", rt.clone()),
        ("client_id", saved.client_id.clone()),
        ("resource", server_url.to_string()),
    ];
    if let Some(s) = &saved.client_secret {
        form.push(("client_secret", s.clone()));
    }
    let next =
        token_request(client, &saved.token_endpoint, &form, &saved.client_id, saved.client_secret.clone(), Some(rt))
            .await
            .ok()?;
    let _ = store.put(server_url, Some(next.clone()));
    Some(next)
}

/// Open `url` in the person's browser (`$BROWSER` first). False when nothing could.
pub fn open_browser(url: &str) -> bool {
    if let Ok(b) = std::env::var("BROWSER") {
        if !b.trim().is_empty() {
            return std::process::Command::new(b.trim()).arg(url).spawn().is_ok();
        }
    }
    let mut c = if cfg!(target_os = "macos") {
        std::process::Command::new("open")
    } else if cfg!(windows) {
        let mut c = std::process::Command::new("rundll32");
        c.arg("url.dll,FileProtocolHandler");
        c
    } else {
        std::process::Command::new("xdg-open")
    };
    c.arg(url).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn().is_ok()
}

/// The store a session reads (tests point it elsewhere).
pub fn store_at(path: Option<&Path>) -> Store {
    Store::new(path.map(Path::to_path_buf).unwrap_or_else(default_store))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_challenge_params() {
        let h = r#"Bearer error="invalid_token", resource_metadata="https://a.example/.well-known/oauth-protected-resource", scope="read write""#;
        assert_eq!(
            challenge_param(h, "resource_metadata").as_deref(),
            Some("https://a.example/.well-known/oauth-protected-resource")
        );
        assert_eq!(challenge_param(h, "scope").as_deref(), Some("read write"));
        assert_eq!(challenge_param("Bearer realm=x", "scope"), None);
    }

    #[test]
    fn store_keeps_tokens_per_server_private() {
        let d = tempfile::tempdir().unwrap();
        let s = Store::new(d.path().join("t.json"));
        let saved =
            Saved { access_token: "a".into(), token_endpoint: "t".into(), client_id: "c".into(), ..Default::default() };
        s.put("https://x/mcp", Some(saved.clone())).unwrap();
        assert_eq!(s.get("https://x/mcp"), Some(saved));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(d.path().join("t.json")).unwrap().permissions().mode() & 0o777, 0o600);
        }
        s.put("https://x/mcp", None).unwrap();
        assert_eq!(s.get("https://x/mcp"), None);
    }
}
