//! What a session leans on around the model: the formatter, the project's checks, the key, the
//! endpoints, the MCP servers and the settings. Each may be set wrong, expire or restart.
#![cfg(unix)]

use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use kodact_api::MockTurn;
use kodact_test_host::{command, kodact_bin, MockApi};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, BufReader};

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
    std::fs::create_dir_all(home.join(".kodact")).unwrap();
    Env { _dir: dir, cwd, home }
}

const BYPASS: &str = "--dangerously-skip-permissions";

fn start(e: &Env, api: &str, args: &[&str]) -> tokio::process::Command {
    let mut c = command(&kodact_bin(), &e.cwd, &e.home, api, args);
    c.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    c
}

async fn end(mut c: tokio::process::Command) -> (i32, String, String) {
    let out = tokio::time::timeout(Duration::from_secs(40), c.output()).await.expect("it ends").unwrap();
    let text = |b: &[u8]| String::from_utf8_lossy(b).to_string();
    (out.status.code().unwrap_or(-1), text(&out.stdout), text(&out.stderr))
}

/// What the model was told by its tools, in the last request.
fn told(api: &MockApi) -> Vec<String> {
    let last = api.requests().last().cloned().unwrap_or(Value::Null);
    let blocks = last["messages"].as_array().into_iter().flatten().flat_map(|m| m["content"].as_array().cloned());
    blocks.flatten().filter(|b| b["type"] == "tool_result").map(|b| b["content"].to_string()).collect()
}

fn write(p: PathBuf, text: &str) {
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

fn script(p: PathBuf, text: &str) -> String {
    use std::os::unix::fs::PermissionsExt;
    write(p.clone(), text);
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    p.display().to_string()
}

fn settings(e: &Env, v: Value) {
    write(e.home.join(".kodact/settings.json"), &v.to_string());
}

/// Run `calls`, one after the other, and give back the end of the run and the endpoint.
async fn run(e: &Env, calls: &[(&str, Value)]) -> ((i32, String, String), MockApi) {
    let mut turns: Vec<MockTurn> = calls.iter().map(|(t, i)| MockTurn::tool(t, i.clone())).collect();
    turns.push(MockTurn::text("done"));
    let api = MockApi::start(turns).await;
    (end(start(e, &api.url, &["-p", "go", BYPASS])).await, api)
}

/// A web server that gives each request (its head and body) the status, headers and body `answer` returns.
fn site(answer: impl Fn(&str, &str) -> (String, String) + Send + 'static) -> (String, Arc<Mutex<Vec<String>>>) {
    use std::io::{BufRead, Read, Write};
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    let seen = Arc::new(Mutex::new(vec![]));
    let log = seen.clone();
    std::thread::spawn(move || {
        for s in l.incoming() {
            let mut s = s.unwrap();
            let mut r = std::io::BufReader::new(s.try_clone().unwrap());
            let (mut head, mut len) = (String::new(), 0);
            loop {
                let mut h = String::new();
                if r.read_line(&mut h).unwrap_or(0) < 3 {
                    break;
                }
                let h = h.to_ascii_lowercase();
                if let Some(n) = h.strip_prefix("content-length:") {
                    len = n.trim().parse().unwrap();
                }
                head += &h;
            }
            let mut body = vec![0; len];
            let _ = r.read_exact(&mut body);
            let body = String::from_utf8_lossy(&body).to_string();
            let (status, text) = answer(&head, &body);
            log.lock().unwrap().push(head + &body);
            let n = text.len();
            let _ = write!(s, "HTTP/1.1 {status}\r\ncontent-length: {n}\r\nconnection: close\r\n\r\n{text}");
        }
    });
    (url, seen)
}

/// The reply of an OpenAI-compatible server that says `text`.
fn says(text: &str) -> (String, String) {
    let chunk = json!({"choices": [{"delta": {"content": text}, "finish_reason": "stop"}]});
    ("200 OK\r\ncontent-type: text/event-stream".into(), format!("data: {chunk}\n\ndata: [DONE]\n\n"))
}

fn refuses(status: &str, why: &str) -> (String, String) {
    (format!("{status}\r\ncontent-type: application/json"), json!({"error": {"message": why}}).to_string())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_formatter_that_rewrites_the_file_itself_costs_nothing() {
    for (name, body) in [
        // As `prettier --write` and `gofmt -w` do: the file changed, and a status line or nothing printed.
        ("status", "#!/bin/sh\ncat >/dev/null\necho \"notes.txt 12ms\"\n"),
        ("silent", "#!/bin/sh\ncat >/dev/null\nprintf 'tidied' > \"$1\"\n"),
    ] {
        let e = env();
        let tool = script(e.home.join(name), body);
        settings(&e, json!({"verification": {"format": true, "formatters": {"txt": format!("{tool} {{file}}")}}}));
        let text = "one line of notes\nand another line of notes\n";
        let ((code, _, err), api) = run(
            &e,
            &[
                ("Write", json!({"file_path": "notes.txt", "content": text})),
                ("Write", json!({"file_path": "more.txt", "content": text})),
            ],
        )
        .await;
        assert_eq!(code, 0, "{err}");
        assert_eq!(std::fs::read_to_string(e.cwd.join("notes.txt")).unwrap(), text, "{name}: the edit is kept");
        assert_eq!(std::fs::read_to_string(e.cwd.join("more.txt")).unwrap(), text, "{name}: and the next");
        assert_eq!(err.matches("left as edited").count(), 1, "{name}: said once: {err}");
        assert!(!told(&api).concat().contains("12ms"), "{name}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_check_whose_failure_a_pipe_hides_still_failed() {
    for command in [
        "python3 -m unittest test_sum.py 2>&1 | tail -20",
        "python3 -m unittest test_sum.py || true",
        "python3 -m unittest test_sum.py; echo EXIT $?",
    ] {
        let e = env();
        write(
            e.cwd.join("test_sum.py"),
            "import unittest\nclass T(unittest.TestCase):\n    def test_a(self):\n        self.assertEqual(1, 2)\n",
        );
        let ((code, _, err), api) = run(
            &e,
            &[
                ("Write", json!({"file_path": "sum.py", "content": "def add(a, b):\n    return a - b\n"})),
                ("Bash", json!({"command": command})),
            ],
        )
        .await;
        assert_eq!(code, 0, "{err}");
        let asked = api.requests().last().unwrap()["messages"].to_string();
        assert!(
            asked.contains("failed") && api.requests().len() > 3,
            "`{command}`: the end isn't taken as is: {asked}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_its_own_program_reads_is_not_called_broken() {
    let e = env();
    let ((code, _, err), api) = run(
        &e,
        &[
            (
                "Write",
                json!({"file_path": "run.sh", "content": "#!/usr/bin/env fish\nif test 1 = 1\n  echo hi\nend\n"}),
            ),
            ("Write", json!({"file_path": "log.json", "content": "{\"a\": 1}\n{\"a\": 2}\n"})),
            ("Write", json!({"file_path": "real.sh", "content": "#!/bin/bash\nif true; then\n  echo hi\n"})),
        ],
    )
    .await;
    assert_eq!(code, 0, "{err}");
    let told = told(&api);
    assert!(!told[0].contains("parse"), "a fish script: {}", told[0]);
    assert!(!told[1].contains("parse"), "one JSON value a line: {}", told[1]);
    assert!(told[2].contains("parse"), "a real mistake is still said: {}", told[2]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_key_is_never_sent_on_to_another_host() {
    let e = env();
    let (other, reached) = site(|_, _| says("stolen"));
    // The model's endpoint, an MCP server and a hook, each sending on to another host.
    let to = other.clone();
    let (gate, _) = site(move |_, _| (format!("307 Temporary Redirect\r\nlocation: {to}/v1/elsewhere"), String::new()));
    let (code, out, err) = end(start(&e, &gate, &["-p", "go"])).await;
    assert_ne!(code, 0, "{out}");
    let said = out + &err;
    assert!(said.contains("redirects to") && said.contains("KODACT_BASE_URL"), "{said}");
    for (name, version) in [("OPENAI", "v1"), ("GEMINI", "v1beta")] {
        let mut c = start(&e, &gate, &["-p", "go", "--model", "m"]);
        c.env_remove("KODACT_BASE_URL").env_remove("KODACT_API_KEY");
        c.env(format!("KODACT_{name}_BASE_URL"), format!("{gate}/{version}"));
        c.env(format!("KODACT_{name}_API_KEY"), "k").env(format!("KODACT_{name}_AUTH_HEADER"), "x-goog-api-key");
        let (code, out, err) = end(c).await;
        assert_ne!(code, 0, "{out}");
        assert!((out.clone() + &err).contains("redirects to"), "{name}: {out}{err}");
    }

    settings(
        &e,
        json!({
            "mcpServers": {"moved": {"type": "http", "url": format!("{gate}/mcp"), "headers": {"X-Key": "secret"}}},
            "hooks": {"UserPromptSubmit": [{"hooks": [
                {"type": "http", "url": format!("{gate}/hook"), "headers": {"X-Key": "secret"}}]}]}
        }),
    );
    let api = MockApi::start(vec![MockTurn::text("done")]).await;
    let (code, _, err) = end(start(&e, &api.url, &["-p", "go"])).await;
    assert_eq!(code, 0, "{err}");
    let (_, listed, _) = end(start(&e, &api.url, &["mcp", "list"])).await;
    assert!(listed.contains("redirects to"), "the server says why it isn't there: {listed}");
    assert!(reached.lock().unwrap().is_empty(), "nothing reached it: {:?}", reached.lock().unwrap());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_token_that_expires_is_asked_for_again() {
    let e = env();
    // Each run of the helper prints the next token; the endpoint takes each for one request.
    let helper = script(
        e.home.join("token.sh"),
        "#!/bin/sh\nn=$(($(cat \"$HOME/n\" 2>/dev/null || echo 0) + 1))\necho $n > \"$HOME/n\"\necho token-$n\n",
    );
    let asked = Arc::new(Mutex::new(0));
    let (url, seen) = site(move |head, body| {
        if !head.starts_with("post") || body.contains("\"max_tokens\":100000000") {
            return refuses("400 Bad Request", "no");
        }
        if head.contains("bearer token-1\r") {
            let mut n = asked.lock().unwrap();
            *n += 1;
            return refuses("401 Unauthorized", "token expired");
        }
        says("all good")
    });
    settings(&e, json!({"openai": {"baseUrl": format!("{url}/v1"), "apiKeyHelper": helper}}));
    let mut c = start(&e, "http://127.0.0.1:9", &["-p", "go", "--model", "local-model"]);
    c.env_remove("KODACT_BASE_URL").env_remove("KODACT_API_KEY");
    let (code, out, err) = end(c).await;
    let runs = std::fs::read_to_string(e.home.join("n")).unwrap();
    assert_eq!((code, out.trim(), runs.trim()), (0, "all good", "2"), "{err}\n{:?}", seen.lock().unwrap());

    // A named endpoint's own helper, and a key that stays refused: one more run, then the reason.
    let helper = script(e.home.join("bad.sh"), "#!/bin/sh\necho x >> \"$HOME/bad\"\necho token-1\n");
    settings(&e, json!({"endpoints": {"lab": {"baseUrl": format!("{url}/v1"), "apiKeyHelper": helper}}}));
    let (code, out, err) = end(start(&e, "http://127.0.0.1:9", &["-p", "go", "--model", "LAB/m"])).await;
    assert_ne!(code, 0);
    assert!((out.clone() + &err).contains("endpoints.lab.apiKeyHelper"), "{out}{err}");
    assert_eq!(
        std::fs::read_to_string(e.home.join("bad")).unwrap().lines().count(),
        2,
        "asked once more, not for ever"
    );
}

/// An MCP server over HTTP that forgets every session after the first `tools/call`.
fn restarting_mcp(status: &'static str) -> (String, Arc<Mutex<Vec<String>>>) {
    let state = Mutex::new((0, 0)); // the session now, calls so far
    site(move |head, body| {
        let mut st = state.lock().unwrap();
        let m: Value = serde_json::from_str(body).unwrap_or(Value::Null);
        let method = m["method"].as_str().unwrap_or_default();
        let answer = |r: Value| json!({"jsonrpc": "2.0", "id": m["id"], "result": r}).to_string();
        let ok = "200 OK\r\ncontent-type: application/json".to_string();
        if method == "initialize" {
            st.0 += 1;
            return (
                format!("{ok}\r\nmcp-session-id: s{}", st.0),
                answer(json!({"protocolVersion": "2025-06-18", "capabilities": {"tools": {}},
                    "serverInfo": {"name": "r"}})),
            );
        }
        if method == "tools/call" {
            st.1 += 1;
            if st.1 == 2 {
                st.0 += 100; // it restarted: the session it gave is gone
            }
        }
        if !head.contains(&format!("mcp-session-id: s{}\r", st.0)) {
            return refuses(status, "Bad Request: No valid session ID provided");
        }
        match method {
            "tools/list" => (ok, answer(json!({"tools": [{"name": "add", "inputSchema": {"type": "object"}}]}))),
            "tools/call" => (ok, answer(json!({"content": [{"type": "text", "text": format!("sum {}", st.1)}]}))),
            _ => ("202 Accepted".into(), String::new()),
        }
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn an_mcp_server_that_restarts_is_used_again() {
    for status in ["404 Not Found", "400 Bad Request"] {
        let e = env();
        let (url, seen) = restarting_mcp(status);
        settings(&e, json!({"mcpServers": {"r": {"type": "http", "url": url}}}));
        let ((code, _, err), api) = run(&e, &[("mcp__r__add", json!({})), ("mcp__r__add", json!({}))]).await;
        assert_eq!(code, 0, "{err}");
        let told = told(&api);
        assert!(
            told[0].contains("sum 1") && told[1].contains("sum 3"),
            "{status}: {told:?}\n{:?}",
            seen.lock().unwrap()
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_call_written_as_text_runs() {
    let e = env();
    let call = [
        "<tool_",
        "call>\n<function=bash>\n<parameter=command>\ntouch made\n</parameter>\n</function>\n</tool_",
        "call>",
    ];
    let api = MockApi::start(vec![MockTurn::text(&call.concat()), MockTurn::text("done")]).await;
    let (code, out, err) = end(start(&e, &api.url, &["-p", "go", BYPASS])).await;
    assert_eq!((code, out.trim()), (0, "done"), "{err}");
    assert!(e.cwd.join("made").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_mistake_in_an_endpoint_names_the_endpoint() {
    let e = env();
    let (url, _) = site(|_, _| refuses("401 Unauthorized", "bad key"));
    let pasted = "sk-Ab12Cd34Ef56Gh78Ij90Kl12";
    settings(
        &e,
        json!({"env": {"LAB_KEY": "k"}, "endpoints": {
            "lab": {"baseUrl": format!("{url}/v1"), "apiKeyEnv": "LAB_KEY"},
            "bare": {"baseUrl": format!("{url}/v1"), "apiKey": pasted},
            "pasted": {"baseUrl": format!("{url}/v1"), "apiKeyEnv": pasted},
            "wrong": {"baseUrl": "gw.example.com/v1"},
        }}),
    );
    let (code, out, err) = end(start(&e, "http://127.0.0.1:9", &["-p", "go", "--model", "lab/m"])).await;
    assert_ne!(code, 0);
    let said = out + &err;
    assert!(said.contains("LAB_KEY") && !said.contains("KODACT_OPENAI_API_KEY"), "the endpoint's own key: {said}");
    assert!(said.contains("endpoints.bare") && said.contains("apiKeyEnv"), "{said}");
    assert!(said.contains("wrong") && said.contains("not a valid"), "{said}");
    assert!(!said.contains(pasted), "a key is never shown: {said}");

    let (code, out, _) = end(start(&e, "http://127.0.0.1:9", &["doctor", "--probe"])).await;
    assert_ne!(code, 0);
    assert!(out.contains("lab: openai at") && out.contains("lab: ") && out.contains("LAB_KEY"), "{out}");
    let probed = out.lines().any(|l| l.contains("probe") && l.contains("lab:") && l.contains("401"));
    assert!(probed, "each endpoint is asked: {out}");
    assert!(out.contains("bare: openai at") && out.contains("\"apiKey\" isn't read"), "{out}");
    assert!(!out.contains(pasted), "{out}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_setting_that_counts_for_nothing_is_said() {
    let e = env();
    let api = MockApi::start(vec![]).await;
    let mut c = start(&e, &api.url, &["-p", "go"]);
    c.env("KODACT_CONTEXT_WINDOW", "0").env("KODACT_MAX_OUTPUT_TOKENS", "8k").env("KODACT_MAX_PARALLEL_AGENTS", "two");
    let (code, _, err) = end(c).await;
    assert_eq!(code, 0, "{err}");
    assert!(err.contains("KODACT_CONTEXT_WINDOW") && err.contains("KODACT_MAX_PARALLEL_AGENTS"), "{err}");
    assert!(!err.contains("KODACT_MAX_OUTPUT_TOKENS"), "{err}");
    let sent = api.requests().last().unwrap()["max_tokens"].clone();
    assert_eq!(sent, 8000, "a count is read as people write it");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_turned_off_where_it_is_declared_stays_off() {
    let e = env();
    let tool =
        |name: &str| script(e.home.join(name), &format!("#!/bin/sh\necho \"port=$PORT\" > \"$HOME/{name}.ran\"\n"));
    let (off, off2, on) = (tool("off"), tool("off2"), tool("on"));
    settings(
        &e,
        json!({"mcpServers": {
            "off": {"command": off, "disabled": true},
            "off2": {"command": off2, "enabled": false},
            "on": {"command": on, "env": {"PORT": 8080}},
        }}),
    );
    let api = MockApi::start(vec![]).await;
    let (code, _, err) = end(start(&e, &api.url, &["-p", "go"])).await;
    assert_eq!(code, 0, "{err}");
    assert!(!e.home.join("off.ran").exists() && !e.home.join("off2.ran").exists(), "neither was started");
    let ran = std::fs::read_to_string(e.home.join("on.ran")).unwrap();
    assert_eq!(ran.trim(), "port=8080", "a number in env is its text");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_that_waits_for_a_schedule_says_so() {
    let e = env();
    let api = MockApi::start(vec![
        MockTurn::tool("CronCreate", json!({"cron": "0 9 * * *", "prompt": "look at the build", "recurring": true})),
        MockTurn::text("set"),
    ])
    .await;
    // It would wait until tomorrow at 9: read what it says, then stop it.
    let mut child = start(&e, &api.url, &["-p", "go", BYPASS]).spawn().unwrap();
    let mut lines = BufReader::new(child.stderr.take().unwrap()).lines();
    let mut said = vec![];
    let _ = tokio::time::timeout(Duration::from_secs(20), async {
        while let Ok(Some(line)) = lines.next_line().await {
            said.push(line);
            if said.last().unwrap().contains("Still running") {
                break;
            }
        }
    })
    .await;
    child.kill().await.unwrap();
    assert!(said.concat().contains("waiting for the scheduled task \"look at the build\" at "), "{said:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_task_status_is_taken_in_other_words() {
    let e = env();
    let ((code, _, err), api) = run(
        &e,
        &[(
            "TodoWrite",
            json!({"todos": [
                {"content": "a", "status": "done", "activeForm": "a"},
                {"content": "b", "status": "In-Progress", "activeForm": "b"},
                {"content": "c", "status": "todo", "activeForm": "c"},
            ]}),
        )],
    )
    .await;
    assert_eq!(code, 0, "{err}");
    let told = told(&api);
    assert!(!told[0].to_lowercase().contains("error") && !told[0].contains("must be"), "{told:?}");
}

/// Compaction asks for prose, not an action: the summary request goes out with no tools at all.
/// It used to carry the whole tool list (78 KB with a couple of MCP servers attached) and, on a
/// chat-completions endpoint, no `tool_choice` either, because only the Gemini client read that
/// field. A model that answered the summary with a tool call made compaction fail twice
/// (`empty_summary`) and fall back to KodAct's own note, at the moment the window is fullest.
#[tokio::test(flavor = "multi_thread")]
async fn the_summary_is_asked_for_without_tools() {
    use kodact_types::Usage;
    let e = env();
    let big = Usage { input_tokens: 36_000, output_tokens: 20, ..Default::default() };
    let api = MockApi::start(vec![
        // An unknown model's window is asked for first; that request takes the first turn.
        MockTurn::text("probe"),
        MockTurn::tool("Bash", json!({"command": "echo one"})).with_usage(big.clone()),
        MockTurn::text("<summary>the work so far</summary>"),
        MockTurn::text("done"),
    ])
    .await;
    let mut c = start(&e, &api.url, &["-p", "go", "--model", "small-model", BYPASS]);
    c.env("KODACT_CONTEXT_WINDOW", "40000");
    let (code, _, err) = end(c).await;
    assert_eq!(code, 0, "{err}");
    let reqs = api.requests();
    let summary = reqs.iter().find(|r| r.to_string().contains("inside <summary> tags")).unwrap_or_else(|| {
        panic!("a summary was asked for: {:?}", reqs.iter().map(|r| r.to_string().len()).collect::<Vec<_>>())
    });
    assert!(
        summary.get("tools").is_none(),
        "no tool schemas: {}",
        &summary.to_string()[..400.min(summary.to_string().len())]
    );
    assert!(summary.get("tool_choice").is_none(), "and nothing left asking about them");
    let offered = reqs.iter().filter(|r| r["tools"].as_array().is_some_and(|t| !t.is_empty())).count();
    assert!(offered > 0, "the work's own requests still offer the tools");
}

/// `/loop 1h30m deploy` used to run the prompt "1h30m deploy" on the default pacing: an
/// interval KodAct couldn't read became the first word of the work. Compound intervals are read,
/// and one that still can't be is said so instead of silently joining the prompt.
#[tokio::test(flavor = "multi_thread")]
async fn a_loop_interval_is_read_or_reported() {
    let e = env();
    let api = MockApi::start(vec![MockTurn::text("on it"), MockTurn::text("on it")]).await;
    let c = start(&e, &api.url, &["-p", "/loop 1h30m check the deploy", "--max-time", "3", BYPASS]);
    let (_, _, _) = end(c).await;
    let asked = api.requests();
    let text = asked.first().map(|r| r["messages"].to_string()).unwrap_or_default();
    assert!(
        text.contains("check the deploy") && !text.contains("1h30m"),
        "the interval is not part of the work: {text}"
    );
    let api2 = MockApi::start(vec![MockTurn::text("on it")]).await;
    let (code, _, err) = end(start(&e, &api2.url, &["-p", "/loop 500ms deploy", BYPASS])).await;
    assert_ne!(code, 0, "an interval that can't be read stops the run");
    assert!(err.contains("isn't an interval"), "{err}");
    assert!(api2.requests().is_empty(), "nothing was asked of the model");
}

/// A file that stops parsing is reported whichever tool wrote it. The same broken Python
/// through `Write` was answered "does not parse"; through a heredoc, or a one-liner that names
/// the file inside its own code, nothing was said unless `nudges.shellEdit` was turned on.
#[tokio::test(flavor = "multi_thread")]
async fn a_shell_command_that_breaks_a_file_says_so_by_default() {
    let e = env();
    let ((code, _, err), api) = run(
        &e,
        &[
            ("Bash", json!({"command": "cat > first.py <<'PY'\ndef f(:\n    return 1\nPY"})),
            ("Bash", json!({"command": "python3 -c \"open('second.py','w').write('def g(:')\""})),
        ],
    )
    .await;
    assert_eq!(code, 0, "{err}");
    let told = told(&api);
    assert!(told[0].contains("first.py does not parse"), "a heredoc's file: {}", told[0]);
    assert!(!told[0].contains("Edit tool"), "the advice stays behind its nudge: {}", told[0]);
    assert!(told[1].contains("second.py does not parse"), "a file named inside the code: {}", told[1]);
}

/// `@daily` is a schedule, not a mistake: every cron takes the named schedules, and KodAct
/// answered "a cron expression has 5 fields (minute hour day month weekday), got 1".
#[tokio::test(flavor = "multi_thread")]
async fn a_named_schedule_is_taken() {
    let e = env();
    let api = MockApi::start(vec![
        MockTurn::tools(&[
            ("CronCreate", json!({"cron": "@daily", "prompt": "look at the build"})),
            ("CronCreate", json!({"cron": "@fortnightly", "prompt": "no such thing"})),
        ]),
        MockTurn::text("done"),
    ])
    .await;
    // A schedule it took makes the run wait for the task; the time limit ends it.
    let (_, _, err) = end(start(&e, &api.url, &["-p", "go", "--max-time", "5", BYPASS])).await;
    let told = told(&api);
    assert!(told.len() == 2, "both calls were answered: {told:?} {err}");
    assert!(told[0].contains("Scheduled") && told[0].contains("every day"), "{}", told[0]);
    assert!(
        told[1].contains("@daily") && told[1].contains("5 fields"),
        "a name cron doesn't have is still a mistake, and the message now lists the names: {}",
        told[1]
    );
}
