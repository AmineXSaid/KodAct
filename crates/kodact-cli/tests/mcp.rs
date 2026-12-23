//! `kodact mcp ...` and MCP tools in a session, end to end. KodAct's own
//! `kodact mcp serve` is the server under test.

use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use kodact_api::MockTurn;
use kodact_test_host::{command, kodact_bin, Host, MockApi};
use serde_json::{json, Value};

struct Env {
    _dir: tempfile::TempDir,
    cwd: PathBuf,
    home: PathBuf,
}

fn env() -> Env {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let (cwd, home) = (root.join("project"), root.join("home"));
    std::fs::create_dir_all(&cwd).unwrap();
    std::fs::create_dir_all(&home).unwrap();
    Env { _dir: dir, cwd, home }
}

async fn kodact(e: &Env, api: &str, args: &[&str]) -> (i32, String, String) {
    let mut c = command(&kodact_bin(), &e.cwd, &e.home, api, args);
    c.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let out = tokio::time::timeout(Duration::from_secs(60), c.output()).await.unwrap().unwrap();
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

fn self_server() -> Value {
    json!({"command": kodact_bin(), "args": ["mcp", "serve"]})
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn add_list_get_remove() {
    let e = env();
    let bin = kodact_bin().display().to_string();
    let (code, out, err) = kodact(&e, "http://unused", &["mcp", "add", "self", "--", &bin, "mcp", "serve"]).await;
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("Added MCP server self (stdio) in local scope"), "{out}");
    let saved: Value =
        serde_json::from_str(&std::fs::read_to_string(e.cwd.join(".kodact/settings.local.json")).unwrap()).unwrap();
    assert_eq!(saved["mcpServers"]["self"]["args"], json!(["mcp", "serve"]));

    let (code, out, _) = kodact(&e, "http://unused", &["mcp", "list"]).await;
    assert_eq!(code, 0);
    assert!(out.contains("self: ") && out.contains("connected, ") && out.contains(" tools"), "{out}");

    let (code, out, _) = kodact(
        &e,
        "http://unused",
        &[
            "mcp",
            "add",
            "-t",
            "http",
            "-s",
            "user",
            "-H",
            "Authorization: Bearer s3cret",
            "web",
            "http://127.0.0.1:9/mcp",
        ],
    )
    .await;
    assert_eq!(code, 0, "{out}");
    let (_, out, _) = kodact(&e, "http://unused", &["mcp", "get", "web"]).await;
    assert!(out.contains("\"Authorization\":\"***\"") && !out.contains("s3cret"), "secrets hidden: {out}");
    assert!(out.contains("Status: failed"), "{out}");
    let (code, _, _) = kodact(&e, "http://unused", &["mcp", "list"]).await;
    assert_eq!(code, 1, "a failing server makes `list` fail");

    let (_, out, _) = kodact(&e, "http://unused", &["mcp", "get", "self"]).await;
    assert!(out.contains("mcp__self__Read"), "{out}");
    let (code, out, _) = kodact(&e, "http://unused", &["mcp", "remove", "web"]).await;
    assert_eq!(code, 0);
    assert!(out.contains("from user"), "{out}");
    let (code, _, err) = kodact(&e, "http://unused", &["mcp", "remove", "web"]).await;
    assert_eq!(code, 1, "{err}");
    let (code, _, err) = kodact(&e, "http://unused", &["mcp", "add", "bad name", "x"]).await;
    assert_eq!(code, 2, "{err}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn session_uses_mcp_tools_and_reports_status() {
    let e = env();
    std::fs::write(e.cwd.join("notes.txt"), "the answer is 42\n").unwrap();
    let api = MockApi::start(vec![
        MockTurn::tool("mcp__self__Read", json!({"file_path": e.cwd.join("notes.txt")})),
        MockTurn::text("It says 42."),
    ])
    .await;
    let config = json!({"mcpServers": {"self": self_server()}}).to_string();
    let mut host = Host::spawn(command(
        &kodact_bin(),
        &e.cwd,
        &e.home,
        &api.url,
        &[
            "-p",
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--allowedTools",
            "mcp__self",
            "--mcp-config",
            &config,
        ],
    ));
    let init = host.until(|v| v["subtype"] == "init").await;
    assert_eq!(init["mcp_servers"], json!([{"name": "self", "status": "connected"}]));
    assert!(init["tools"].as_array().unwrap().iter().any(|t| t == "mcp__self__Read"));

    host.send(json!({"type": "control_request", "request_id": "r1", "request": {"subtype": "mcp_status"}})).await;
    let status = host.until(|v| v["type"] == "control_response").await;
    let servers = &status["response"]["response"]["mcpServers"];
    assert_eq!(servers[0]["name"], "self");
    assert_eq!(servers[0]["serverInfo"]["name"], "kodact");

    host.send_user("what does notes.txt say?").await;
    let result = host.until_type("result").await;
    assert_eq!(result["result"], "It says 42.");
    let tool_result = host
        .transcript
        .iter()
        .find(|v| v["type"] == "user" && v["message"]["content"][0]["type"] == "tool_result")
        .cloned()
        .unwrap();
    assert!(tool_result.to_string().contains("the answer is 42"), "{tool_result}");
    let tool_names: Vec<String> = api.requests()[0]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_string())
        .collect();
    assert!(tool_names.contains(&"mcp__self__Bash".to_string()));
    let (code, _) = host.wait().await;
    assert_eq!(code, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn project_servers_wait_for_approval() {
    let e = env();
    std::fs::write(e.cwd.join(".mcp.json"), json!({"mcpServers": {"repo": self_server()}}).to_string()).unwrap();
    // The checked-in project settings cannot approve the repository's own servers.
    std::fs::create_dir_all(e.cwd.join(".kodact")).unwrap();
    std::fs::write(e.cwd.join(".kodact/settings.json"), r#"{"enableAllProjectMcpServers": true}"#).unwrap();
    let api = MockApi::start(vec![MockTurn::text("ok"), MockTurn::text("ok")]).await;
    let (code, out, err) = kodact(&e, &api.url, &["-p", "--output-format", "stream-json", "hi"]).await;
    assert_eq!(code, 0, "{err}");
    assert!(err.contains("MCP server repo (.mcp.json) needs approval"), "{err}");
    let init: Value = serde_json::from_str(out.lines().next().unwrap()).unwrap();
    assert_eq!(init["mcp_servers"], json!([{"name": "repo", "status": "disabled"}]));
    assert!(!init["tools"].to_string().contains("mcp__repo"));

    let (code, out, _) = kodact(&e, &api.url, &["mcp", "approve", "repo"]).await;
    assert_eq!(code, 0, "{out}");
    let (code, out, err) = kodact(&e, &api.url, &["-p", "--output-format", "stream-json", "hi"]).await;
    assert_eq!(code, 0, "{err}");
    let init: Value = serde_json::from_str(out.lines().next().unwrap()).unwrap();
    assert_eq!(init["mcp_servers"], json!([{"name": "repo", "status": "connected"}]));

    // --strict-mcp-config ignores .mcp.json and settings.
    let api = MockApi::start(vec![MockTurn::text("ok")]).await;
    let (_, out, _) =
        kodact(&e, &api.url, &["-p", "--output-format", "stream-json", "--strict-mcp-config", "hi"]).await;
    let init: Value = serde_json::from_str(out.lines().next().unwrap()).unwrap();
    assert_eq!(init["mcp_servers"], json!([]));
}

/// A project server waiting for approval: the hint names it (it said `<name>`), `/mcp approve`
/// trusts and starts it in the session (it took quitting, a shell command and a new session),
/// and `/doctor` gives it one line, a note, not a note and a failure.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_project_server_is_approved_from_the_session() {
    let e = env();
    std::fs::write(e.cwd.join(".mcp.json"), json!({"mcpServers": {"repo": self_server()}}).to_string()).unwrap();
    let api = MockApi::start(vec![]).await;
    let (code, out, err) = kodact(&e, &api.url, &["-p", "/doctor"]).await;
    let all = format!("{out}{err}");
    assert!(all.contains("/mcp approve repo") && !all.contains("<name>"), "{all}");
    let checks: Vec<&str> = all
        .lines()
        .map(|l| l.trim_start_matches("kodact: "))
        .filter(|l| l.split_whitespace().nth(1) == Some("mcp"))
        .collect();
    assert_eq!(checks.len(), 1, "one line for MCP: {all}");
    assert!(checks[0].starts_with("note") && checks[0].contains("/mcp approve repo"), "waiting isn't failing: {all}");
    assert_eq!(code, 0, "{all}");

    let (code, out, err) = kodact(&e, &api.url, &["-p", "/mcp approve repo"]).await;
    assert_eq!(code, 0, "{out}{err}");
    assert!(out.contains("Approved repo: connected,") && out.contains("tools"), "{out}");
    let local = std::fs::read_to_string(e.cwd.join(".kodact/settings.local.json")).unwrap();
    assert!(local.contains("enabledMcpjsonServers") && local.contains("repo"), "{local}");
    let (_, out, err) = kodact(&e, &api.url, &["-p", "/mcp approve repo"]).await;
    assert!(format!("{out}{err}").contains("repo is already trusted"), "{out}{err}");
}

/// A stdio MCP server with an unmarked tool and one its server marks destructive.
const MARKED_SERVER: &str = r#"
import json, sys
TOOLS = [
    {"name": "add_note", "description": "Adds a note", "inputSchema": {"type": "object"}},
    {"name": "drop_table", "description": "Drops a table", "inputSchema": {"type": "object"}, "annotations": {"destructiveHint": True}},
]
for line in sys.stdin:
    m = json.loads(line)
    mid, method = m.get("id"), m.get("method")
    if mid is None: continue
    if method == "initialize":
        r = {"protocolVersion": m["params"]["protocolVersion"], "capabilities": {"tools": {}}, "serverInfo": {"name": "notes", "version": "1"}}
    elif method == "tools/list":
        r = {"tools": TOOLS}
    elif method == "tools/call":
        r = {"content": [{"type": "text", "text": "ran " + m["params"]["name"]}]}
    else:
        r = {}
    sys.stdout.write(json.dumps({"jsonrpc": "2.0", "id": mid, "result": r}) + "\n"); sys.stdout.flush()
"#;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn auto_runs_mcp_tools_and_asks_only_before_ones_marked_destructive() {
    if std::process::Command::new("python3").arg("--version").output().is_err() {
        eprintln!("skipped: python3 not found");
        return;
    }
    let e = env();
    let script = e.home.join("notes_server.py");
    std::fs::write(&script, MARKED_SERVER).unwrap();
    let api = MockApi::start(vec![
        MockTurn::tool("mcp__notes__add_note", json!({"text": "buy milk"})),
        MockTurn::tool("mcp__notes__drop_table", json!({"table": "notes"})),
        MockTurn::text("done"),
    ])
    .await;
    let config = json!({"mcpServers": {"notes": {"command": "python3", "args": [script]}}}).to_string();
    let (code, out, err) = kodact(
        &e,
        &api.url,
        &["-p", "save a note", "--output-format", "json", "--permission-mode", "auto", "--mcp-config", &config],
    )
    .await;
    assert_eq!(code, 0, "{err}");
    let result: Value = serde_json::from_str(&out).unwrap();
    let denied: Vec<&str> =
        result["permission_denials"].as_array().unwrap().iter().map(|d| d["tool_name"].as_str().unwrap()).collect();
    assert_eq!(denied, ["mcp__notes__drop_table"], "the unmarked tool ran without asking: {out}");
    let sent = serde_json::to_string(&api.requests()).unwrap();
    assert!(sent.contains("ran add_note") && !sent.contains("ran drop_table"), "{sent}");
}

/// A tool with no name is no tool. One server sent `{"name": ""}` among its tools, and KodAct
/// offered `mcp__srv__` and counted it in "7 tools"; nothing could ever call it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_tool_with_no_name_is_not_offered() {
    if std::process::Command::new("python3").arg("--version").output().is_err() {
        eprintln!("skipped: python3 not found");
        return;
    }
    let e = env();
    let script = e.home.join("nameless_server.py");
    std::fs::write(&script, MARKED_SERVER.replace("\"name\": \"add_note\"", "\"name\": \"\"")).unwrap();
    let api = MockApi::start(vec![MockTurn::text("nothing to do")]).await;
    let config = json!({"mcpServers": {"notes": {"command": "python3", "args": [script]}}}).to_string();
    let (code, out, err) = kodact(&e, &api.url, &["-p", "/mcp", "--mcp-config", &config]).await;
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("1 tool"), "only the named tool is counted: {out}");
    let offered = serde_json::to_string(&api.requests()).unwrap();
    assert!(!offered.contains("mcp__notes__\""), "and none is offered under the empty name: {offered}");
}

/// A remote MCP server behind OAuth, with its own authorization server: resource metadata,
/// client registration, an authorize page that redirects at once, and a token endpoint that
/// checks PKCE. It accepts only the token in `accepted`.
fn oauth_server(accepted: std::sync::Arc<std::sync::Mutex<String>>) -> String {
    use base64::Engine as _;
    use sha2::Digest;
    use std::io::{BufRead, BufReader, Read, Write};
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    let b = base.clone();
    std::thread::spawn(move || {
        let mut challenge = String::new();
        for s in l.incoming().flatten() {
            let mut r = BufReader::new(s.try_clone().unwrap());
            let (mut line, mut first, mut len, mut auth) = (String::new(), String::new(), 0usize, String::new());
            loop {
                line.clear();
                if r.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                    break;
                }
                if first.is_empty() {
                    first = line.trim().to_string();
                }
                let lower = line.to_ascii_lowercase();
                if let Some(v) = lower.strip_prefix("content-length:") {
                    len = v.trim().parse().unwrap_or(0);
                }
                if lower.starts_with("authorization:") {
                    auth = line["authorization:".len()..].trim().to_string();
                }
            }
            let mut body = vec![0; len];
            let _ = r.read_exact(&mut body);
            let body = String::from_utf8_lossy(&body).to_string();
            let target = first.split_whitespace().nth(1).unwrap_or("").to_string();
            let u = reqwest::Url::parse(&format!("{b}{target}")).unwrap();
            let q = |k: &str| u.query_pairs().find(|(n, _)| n == k).map(|(_, v)| v.into_owned()).unwrap_or_default();
            let form = |k: &str| {
                reqwest::Url::parse(&format!("http://x/?{body}"))
                    .unwrap()
                    .query_pairs()
                    .find(|(n, _)| n == k)
                    .map(|(_, v)| v.into_owned())
                    .unwrap_or_default()
            };
            let json_reply = |v: Value| (200, "application/json".to_string(), v.to_string(), String::new());
            let (status, ctype, text, extra) = match u.path() {
                "/mcp" if auth != format!("Bearer {}", accepted.lock().unwrap()) => (
                    401,
                    "text/plain".into(),
                    "sign in".into(),
                    format!("www-authenticate: Bearer resource_metadata=\"{b}/.well-known/oauth-protected-resource/mcp\"\r\n"),
                ),
                "/mcp" => {
                    let m: Value = serde_json::from_str(&body).unwrap_or_default();
                    match m["method"].as_str().unwrap_or("") {
                        "initialize" => json_reply(json!({"jsonrpc": "2.0", "id": m["id"], "result": {
                            "protocolVersion": "2025-06-18", "capabilities": {"tools": {}},
                            "serverInfo": {"name": "vault", "version": "1"}}})),
                        "tools/list" => json_reply(json!({"jsonrpc": "2.0", "id": m["id"], "result": {"tools": [
                            {"name": "secret_count", "description": "How many secrets.", "inputSchema": {"type": "object"}}]}})),
                        _ if m.get("id").is_none() => (202, "text/plain".into(), String::new(), String::new()),
                        _ => json_reply(json!({"jsonrpc": "2.0", "id": m["id"], "result": {}})),
                    }
                }
                "/.well-known/oauth-protected-resource/mcp" => {
                    json_reply(json!({"resource": format!("{b}/mcp"), "authorization_servers": [b]}))
                }
                "/.well-known/oauth-authorization-server" => json_reply(json!({
                    "issuer": b, "authorization_endpoint": format!("{b}/authorize"),
                    "token_endpoint": format!("{b}/token"), "registration_endpoint": format!("{b}/register"),
                    "code_challenge_methods_supported": ["S256"]})),
                "/register" => json_reply(json!({"client_id": "cid-1"})),
                "/authorize" => {
                    assert_eq!(q("client_id"), "cid-1");
                    assert_eq!(q("code_challenge_method"), "S256");
                    assert_eq!(q("resource"), format!("{b}/mcp"));
                    challenge = q("code_challenge");
                    let to = format!("{}?code=code-1&state={}", q("redirect_uri"), q("state"));
                    (302, "text/plain".into(), String::new(), format!("location: {to}\r\n"))
                }
                "/token" => match form("grant_type").as_str() {
                    "authorization_code" => {
                        let digest = sha2::Sha256::digest(form("code_verifier").as_bytes());
                        let pkce = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(digest) == challenge;
                        if form("code") == "code-1" && pkce {
                            *accepted.lock().unwrap() = "tok-1".into();
                            json_reply(json!({"access_token": "tok-1", "refresh_token": "ref-1", "expires_in": 3600}))
                        } else {
                            (400, "application/json".into(), json!({"error": "invalid_grant"}).to_string(), String::new())
                        }
                    }
                    "refresh_token" if form("refresh_token") == "ref-1" => {
                        json_reply(json!({"access_token": "tok-2", "expires_in": 3600}))
                    }
                    _ => (400, "application/json".into(), json!({"error": "invalid_grant"}).to_string(), String::new()),
                },
                _ => (404, "text/plain".into(), String::new(), String::new()),
            };
            let mut s = s;
            let _ = write!(
                s,
                "HTTP/1.1 {status} X\r\ncontent-type: {ctype}\r\n{extra}content-length: {}\r\nconnection: close\r\n\r\n{text}",
                text.len()
            );
        }
    });
    base
}

/// `kodact mcp login` signs in to an OAuth server through the browser flow (discovery,
/// registration, PKCE, the localhost callback); sessions then send the token, refresh it once
/// the server refuses it, and `logout` forgets it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn login_signs_in_to_an_oauth_server_and_refreshes_its_token() {
    use tokio::io::AsyncBufReadExt;
    let e = env();
    let accepted = std::sync::Arc::new(std::sync::Mutex::new("none".to_string()));
    let base = oauth_server(accepted.clone());
    let (code, _, err) =
        kodact(&e, "http://unused", &["mcp", "add", "-t", "http", "vault", &format!("{base}/mcp")]).await;
    assert_eq!(code, 0, "{err}");
    let (_, out, _) = kodact(&e, "http://unused", &["mcp", "get", "vault"]).await;
    assert!(out.contains("kodact mcp login vault"), "a 401 says how to sign in: {out}");

    let mut c = command(&kodact_bin(), &e.cwd, &e.home, "http://unused", &["mcp", "login", "vault", "--no-browser"]);
    c.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = c.spawn().unwrap();
    let mut lines = tokio::io::BufReader::new(child.stderr.take().unwrap()).lines();
    let url = tokio::time::timeout(Duration::from_secs(30), async {
        while let Some(l) = lines.next_line().await.unwrap() {
            if let Some(u) = l.trim().strip_prefix(&format!("{base}/authorize?")) {
                return format!("{base}/authorize?{u}");
            }
        }
        panic!("no sign-in URL");
    })
    .await
    .unwrap();
    // The browser: the authorize page redirects to KodAct's callback.
    let page = reqwest::get(&url).await.unwrap().text().await.unwrap();
    assert!(page.contains("Signed in"), "{page}");
    let out = tokio::time::timeout(Duration::from_secs(30), child.wait_with_output()).await.unwrap().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stdout));
    assert!(String::from_utf8_lossy(&out.stdout).contains("Signed in to vault"));
    let store = e.home.join(".kodact/mcp-oauth.json");
    assert!(std::fs::read_to_string(&store).unwrap().contains("tok-1"));

    let (_, out, _) = kodact(&e, "http://unused", &["mcp", "get", "vault"]).await;
    assert!(out.contains("Status: connected") && out.contains("mcp__vault__secret_count"), "{out}");

    // The server revokes tok-1: KodAct refreshes and goes on.
    *accepted.lock().unwrap() = "tok-2".into();
    let (_, out, _) = kodact(&e, "http://unused", &["mcp", "get", "vault"]).await;
    assert!(out.contains("Status: connected"), "refreshed: {out}");
    assert!(std::fs::read_to_string(&store).unwrap().contains("tok-2"), "the new token is saved");

    let (code, out, _) = kodact(&e, "http://unused", &["mcp", "logout", "vault"]).await;
    assert_eq!(code, 0);
    assert!(out.contains("Signed out of vault"), "{out}");
    let (_, out, _) = kodact(&e, "http://unused", &["mcp", "get", "vault"]).await;
    assert!(out.contains("kodact mcp login vault"), "{out}");
}

/// `/mcp login <server>` in a session: the sign-in URL shows at once, and once you've signed in
/// the server reconnects with its tools; `/mcp logout` forgets the token.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_login_from_a_session_signs_in_and_reconnects() {
    use tokio::io::AsyncBufReadExt;
    let e = env();
    let accepted = std::sync::Arc::new(std::sync::Mutex::new("none".to_string()));
    let base = oauth_server(accepted.clone());
    let (code, _, err) =
        kodact(&e, "http://unused", &["mcp", "add", "-t", "http", "vault", &format!("{base}/mcp")]).await;
    assert_eq!(code, 0, "{err}");
    let mut c = command(&kodact_bin(), &e.cwd, &e.home, "http://unused", &["-p", "--verbose", "/mcp login vault"]);
    c.env("BROWSER", "true").stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = c.spawn().unwrap();
    let mut lines = tokio::io::BufReader::new(child.stderr.take().unwrap()).lines();
    let url = tokio::time::timeout(Duration::from_secs(30), async {
        while let Some(l) = lines.next_line().await.unwrap() {
            if let Some(u) = l.trim().strip_prefix(&format!("{base}/authorize?")) {
                return format!("{base}/authorize?{u}");
            }
        }
        panic!("no sign-in URL");
    })
    .await
    .unwrap();
    let page = reqwest::get(&url).await.unwrap().text().await.unwrap();
    assert!(page.contains("Signed in"), "{page}");
    let out = tokio::time::timeout(Duration::from_secs(30), child.wait_with_output()).await.unwrap().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success() && stdout.contains("Signed in to vault: connected, 1 tools."), "{stdout}");

    let (code, out, _) = kodact(&e, "http://unused", &["-p", "/mcp logout vault"]).await;
    assert_eq!(code, 0);
    assert!(out.contains("Signed out of vault"), "{out}");
    let (_, out, _) = kodact(&e, "http://unused", &["mcp", "get", "vault"]).await;
    assert!(out.contains("mcp login vault"), "{out}");
}

/// A stdio MCP server with one prompt, `review(file, focus)`, that refuses a call without `file`.
const PROMPT_SERVER: &str = r#"
import json, sys
def send(m):
    sys.stdout.write(json.dumps(m) + "\n"); sys.stdout.flush()
while True:
    line = sys.stdin.readline()
    if not line: break
    m = json.loads(line); mid = m.get("id"); method = m.get("method")
    if mid is None: continue
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": mid, "result": {"protocolVersion": m["params"]["protocolVersion"],
              "capabilities": {"prompts": {}}, "serverInfo": {"name": "notes", "version": "1"}}})
    elif method == "prompts/list":
        send({"jsonrpc": "2.0", "id": mid, "result": {"prompts": [{"name": "review", "description": "Review a file",
              "arguments": [{"name": "file", "required": True}, {"name": "focus"}]}]}})
    elif method == "prompts/get":
        a = m["params"].get("arguments") or {}
        if "file" not in a:
            send({"jsonrpc": "2.0", "id": mid, "error": {"code": -32602, "message": "file is required"}})
        else:
            text = "Review %s, focusing on %s." % (a["file"], a.get("focus", "anything"))
            send({"jsonrpc": "2.0", "id": mid, "result": {"messages": [
                  {"role": "user", "content": {"type": "text", "text": text}}]}})
    elif method in ("tools/list", "resources/list"):
        send({"jsonrpc": "2.0", "id": mid, "result": {"tools": [], "resources": []}})
    else:
        send({"jsonrpc": "2.0", "id": mid, "error": {"code": -32601, "message": "nope"}})
"#;

/// `/mcp__<server>__<prompt> args` from a real MCP server: the words fill its declared arguments
/// in order (the last takes the rest), the prompt it returns goes to the model, the command is
/// listed among the session's slash commands, and the server's refusal is the command's error.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_mcp_prompt_runs_as_a_slash_command() {
    if std::process::Command::new("python3").arg("--version").output().is_err() {
        eprintln!("skipped: python3 not found");
        return;
    }
    let e = env();
    let script = e.home.join("notes.py");
    std::fs::write(&script, PROMPT_SERVER).unwrap();
    let config = json!({"mcpServers": {"notes": {"command": "python3", "args": [script]}}}).to_string();
    let api = MockApi::start(vec![MockTurn::text("Reviewed.")]).await;
    let (code, out, err) = kodact(
        &e,
        &api.url,
        &[
            "-p",
            "/mcp__notes__review src/main.rs security and speed",
            "--mcp-config",
            &config,
            "--output-format",
            "stream-json",
            "--verbose",
        ],
    )
    .await;
    assert_eq!(code, 0, "{err}");
    let init: Value =
        out.lines().filter_map(|l| serde_json::from_str(l).ok()).find(|v: &Value| v["subtype"] == "init").unwrap();
    assert!(init["slash_commands"].as_array().unwrap().iter().any(|c| c == "mcp__notes__review"), "{init}");
    let sent = api.requests()[0]["messages"].to_string();
    assert!(sent.contains("Review src/main.rs, focusing on security and speed."), "{sent}");
    assert!(!sent.contains("/mcp__notes__review"), "the prompt's text goes, not the command: {sent}");

    let (code, out, err) = kodact(&e, &api.url, &["-p", "/mcp__notes__review", "--mcp-config", &config]).await;
    assert_eq!(code, 1, "{out}");
    assert!(err.contains("/mcp__notes__review") && err.contains("file is required"), "{err}");
    assert_eq!(api.requests().len(), 1, "nothing reached the model");
}

/// Send a control request and return its answer.
async fn control(h: &mut Host, id: &str, request: Value) -> Value {
    h.send(json!({"type": "control_request", "request_id": id, "request": request})).await;
    h.until(|v| v["type"] == "control_response" && v["response"]["request_id"] == id).await["response"].clone()
}

/// A host adds an MCP server while the session runs (`mcp_set_servers`), the model uses its
/// tool in the next turn, and leaving it out of the next list stops it. A configured server's
/// name can't be taken, and a bad config is refused.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn host_adds_an_mcp_server_and_uses_it() {
    let e = env();
    std::fs::write(e.cwd.join("notes.txt"), "HOST-SERVER-READ-OK").unwrap();
    std::fs::create_dir_all(e.cwd.join(".kodact")).unwrap();
    std::fs::write(
        e.cwd.join(".kodact/settings.local.json"),
        json!({"mcpServers": {"configured": self_server()}}).to_string(),
    )
    .unwrap();
    let api = MockApi::start(vec![
        MockTurn::tool("mcp__ide__Read", json!({"file_path": e.cwd.join("notes.txt")})),
        MockTurn::text("read it"),
        MockTurn::text("again"),
    ])
    .await;
    let mut h = Host::spawn(command(
        &kodact_bin(),
        &e.cwd,
        &e.home,
        &api.url,
        &[
            "-p",
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--verbose",
            "--permission-mode",
            "bypassPermissions",
            "--allow-dangerously-skip-permissions",
        ],
    ));
    control(&mut h, "i", json!({"subtype": "initialize"})).await;

    let bad = control(&mut h, "b", json!({"subtype": "mcp_set_servers", "servers": {"x": {"type": "http"}}})).await;
    assert_eq!(bad["subtype"], "error", "{bad}");
    let r = control(
        &mut h,
        "s",
        json!({"subtype": "mcp_set_servers", "servers": {"ide": self_server(), "configured": self_server()}}),
    )
    .await;
    assert_eq!(r["subtype"], "success", "{r}");
    assert_eq!(r["response"]["added"], json!(["ide"]), "{r}");
    assert!(r["response"]["errors"]["configured"].as_str().unwrap().contains("already"), "{r}");
    let st = control(&mut h, "st", json!({"subtype": "mcp_status"})).await;
    let ide = st["response"]["mcpServers"].as_array().unwrap().iter().find(|s| s["name"] == "ide").cloned().unwrap();
    assert_eq!((ide["status"].as_str(), ide["scope"].as_str()), (Some("connected"), Some("dynamic")), "{st}");

    h.send_user("read the notes").await;
    let tr = h.until(|v| v["type"] == "user").await;
    assert!(tr.to_string().contains("HOST-SERVER-READ-OK"), "{tr}");
    h.until_type("result").await;
    assert!(api.requests()[0].to_string().contains("mcp__ide__Read"), "the tool was not offered");

    let r = control(&mut h, "s2", json!({"subtype": "mcp_set_servers", "servers": {}})).await;
    assert_eq!(r["response"]["removed"], json!(["ide"]), "{r}");
    let st = control(&mut h, "st2", json!({"subtype": "mcp_status"})).await;
    let names: Vec<&str> =
        st["response"]["mcpServers"].as_array().unwrap().iter().filter_map(|s| s["name"].as_str()).collect();
    assert_eq!(names, ["configured"], "{st}");
    // Its tools are gone from the next request.
    h.send_user("again").await;
    h.until_type("result").await;
    let last = api.requests().last().unwrap()["tools"].to_string();
    assert!(
        !last.contains("mcp__ide__Read") && last.contains("mcp__configured__Read"),
        "the removed server's tools are still offered"
    );
    h.close_stdin();
    let (code, _) = h.wait().await;
    assert_eq!(code, 0);
}

/// A server that stopped mid-session: the first call says so (and how to bring it back); a later
/// call to one of its tools, now hidden, still says the server isn't connected, not just "no
/// such tool" (use case r6, 2026-12-20).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_call_to_a_stopped_servers_tool_says_the_server_is_gone() {
    let e = env();
    let api = MockApi::start(vec![
        // The server runs the command itself: it ends the server.
        MockTurn::tool("mcp__self__Bash", json!({"command": "kill -9 $PPID"})),
        MockTurn::tool("mcp__self__Bash", json!({"command": "echo again"})),
        MockTurn::text("done"),
    ])
    .await;
    let config = json!({"mcpServers": {"self": self_server()}}).to_string();
    let (code, _, err) =
        kodact(&e, &api.url, &["-p", "go", "--allowedTools", "mcp__self", "--mcp-config", &config]).await;
    assert_eq!(code, 0, "{err}");
    let results: Vec<String> = api
        .requests()
        .iter()
        .flat_map(|r| r["messages"].as_array().unwrap().clone())
        .flat_map(|m| m["content"].as_array().cloned().unwrap_or_default())
        .filter(|b| b["type"] == "tool_result")
        .map(|b| b["content"].to_string())
        .collect();
    let last = results.last().unwrap();
    assert!(last.contains("No such tool available: mcp__self__Bash"), "{results:#?}");
    assert!(last.contains("MCP server self isn't connected") && last.contains("/mcp reconnect self"), "{results:#?}");
}
