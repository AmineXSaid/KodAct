//! The public CLI contract (docs/CLI.md), checked at the process boundary:
//! stdout, stderr and exit status separately, with a clean environment.

use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::Duration;

use kodact_api::MockTurn;
use kodact_test_host::{kodact_bin, MockApi};
use serde_json::Value;

struct Env {
    _dir: tempfile::TempDir,
    cwd: PathBuf,
    home: PathBuf,
}

fn env_with_cwd(name: &str) -> Env {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let cwd = root.join(name);
    let home = root.join("home");
    std::fs::create_dir_all(&cwd).unwrap();
    std::fs::create_dir_all(&home).unwrap();
    Env { _dir: dir, cwd, home }
}

fn env() -> Env {
    env_with_cwd("project")
}

/// A clean environment: no credentials, no network endpoint, isolated home.
fn kodact(e: &Env, args: &[&str]) -> Command {
    let mut c = Command::new(kodact_bin());
    c.args(args)
        .current_dir(&e.cwd)
        .env_clear()
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .env("HOME", &e.home)
        .env("KODACT_HOME", e.home.join(".kodact"))
        // The test wrote the project's settings: they are used (trust has its own tests in e2e.rs).
        .env("KODACT_TRUST_FOLDER", "1")
        .stdin(Stdio::null());
    c
}

fn run<C: std::borrow::BorrowMut<Command>>(mut c: C) -> (i32, String, String) {
    let o: Output = c.borrow_mut().output().unwrap();
    (
        o.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&o.stdout).into(),
        String::from_utf8_lossy(&o.stderr).into(),
    )
}

fn with_api(mut c: Command, api: &MockApi) -> Command {
    c.env("KODACT_BASE_URL", &api.url)
        .env("KODACT_API_KEY", "sk-test-key-0123456789abcdef")
        .env("KODACT_MAX_RETRIES", "0");
    c
}

#[test]
fn help_and_version_need_no_credentials_or_network() {
    let e = env();
    for args in [
        &["--help"][..],
        &["-h"],
        &["config", "--help"],
        &["completion", "--help"],
        &["doctor", "--help"],
        &["help", "config"],
    ] {
        let (code, out, err) = run(kodact(&e, args));
        assert_eq!(code, 0, "{args:?}: {err}");
        assert!(out.contains("Usage"), "{args:?}: help goes to stdout");
        assert!(err.is_empty(), "{args:?}: {err}");
    }
    let (code, out, _) = run(kodact(&e, &["--version"]));
    assert_eq!(code, 0);
    assert!(out.trim().ends_with("(KodAct)"));
}

#[test]
fn usage_errors_exit_2_on_stderr() {
    let e = env();
    std::fs::write(e.cwd.join("broken.json"), "{ not json").unwrap();
    for args in [
        &["--bogus"][..],
        &["-p", "--output-format", "yaml", "x"],
        &["-p", "--max-turns", "0", "x"],
        &["-p", "--effort", "extreme", "x"],
        &["-p", "--session-id", "not-a-uuid", "x"],
        &["-p", "--add-dir", "/does/not/exist", "x"],
        &["-p", "--settings", "/nope/settings.json", "x"],
        &["-p", "--settings", "{\"model\": ", "x"],
        &["-p", "--settings", "broken.json", "x"],
        &["config", "nope"],
    ] {
        let (code, out, err) = run(kodact(&e, args));
        assert_eq!(code, 2, "{args:?}: {err}");
        assert!(out.is_empty(), "{args:?}: stdout must stay empty, got {out}");
        assert!(!err.is_empty());
    }
}

#[test]
fn missing_credentials_exit_3_with_a_next_step() {
    let e = env();
    let (code, out, err) = run(kodact(&e, &["-p", "hello"]));
    assert_eq!(code, 3);
    assert!(out.is_empty());
    assert!(err.contains("KODACT_API_KEY") && err.contains("kodact doctor"), "{err}");
    // In JSON mode stdout holds exactly one error document.
    let (code, out, _) = run(kodact(&e, &["-p", "--output-format", "json", "hello"]));
    assert_eq!(code, 3);
    let v: Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(v["type"], "error");
    assert_eq!(v["error"]["exit_code"], 3);
}

#[test]
fn interactive_mode_needs_a_terminal_and_input() {
    let e = env();
    let (code, out, err) = run(kodact(&e, &[]));
    assert_eq!(code, 2);
    assert!(out.is_empty());
    assert!(err.contains("needs a terminal") && err.contains("kodact -p"), "{err}");
    let (code, _, err) = run(kodact(&e, &["--no-input"]));
    assert_eq!(code, 2);
    assert!(err.contains("--no-input"), "{err}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn text_results_on_stdout_diagnostics_on_stderr() {
    let e = env();
    let api = MockApi::start(vec![MockTurn::text("the answer")]).await;
    let (code, out, err) = run(with_api(kodact(&e, &["-p", "q"]), &api));
    assert_eq!((code, out.as_str()), (0, "the answer\n"), "{err}");
    // An error no retry fixes (a 500 or a 429 is waited out first).
    let api = MockApi::start(vec![MockTurn::http_error(400, "invalid_request_error")]).await;
    let (code, out, err) = run(with_api(kodact(&e, &["-p", "q"]), &api));
    assert_eq!(code, 1);
    assert!(out.is_empty(), "errors never go to stdout: {out}");
    assert_eq!(err.matches("API Error").count(), 1, "the error is reported once: {err}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn prompts_starting_with_a_dash_and_paths_with_spaces() {
    let e = env_with_cwd("my project dir");
    let api = MockApi::start(vec![MockTurn::text("ok")]).await;
    let (code, out, err) = run(with_api(kodact(&e, &["-p", "--", "-v means verbose?"]), &api));
    assert_eq!((code, out.trim()), (0, "ok"), "{err}");
    let sent = api.requests()[0]["messages"][0]["content"].as_array().unwrap().last().unwrap()["text"].clone();
    assert_eq!(sent, "-v means verbose?");
}

#[test]
fn color_follows_no_color_and_flag() {
    let e = env();
    let (_, _, err) = run(kodact(&e, &["-p", "x"]).env("NO_COLOR", "1"));
    assert!(!err.contains('\x1b'), "{err:?}");
    let (_, _, err) = run(kodact(&e, &["-p", "x", "--color", "always"]));
    assert!(err.contains('\x1b'), "{err:?}");
    let (_, _, err) = run(kodact(&e, &["-p", "x", "--color", "never"]).env("FORCE_COLOR", "1"));
    assert!(!err.contains('\x1b'), "--color never wins over FORCE_COLOR");
}

#[test]
fn config_redacts_secrets_and_shows_origin_and_paths() {
    let e = env();
    std::fs::create_dir_all(e.cwd.join(".kodact")).unwrap();
    std::fs::write(
        e.cwd.join(".kodact/settings.json"),
        r#"{"model": "sonnet", "env": {"KODACT_API_KEY": "sk-secret-value-1234567890", "DEBUG": "1"}}"#,
    )
    .unwrap();
    let (code, out, _) = run(kodact(&e, &["config", "list"]));
    assert_eq!(code, 0);
    assert!(!out.contains("sk-secret-value"), "{out}");
    let v: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["env"]["KODACT_API_KEY"], "<redacted>");
    assert_eq!(v["env"]["DEBUG"], "1");
    let (_, out, _) = run(kodact(&e, &["config", "list", "--origin"]));
    let v: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["model"]["source"], "projectSettings");
    assert!(v["model"]["file"].as_str().unwrap().ends_with(".kodact/settings.json"));
    let (code, out, _) = run(kodact(&e, &["config", "get", "env.KODACT_API_KEY"]));
    assert_eq!((code, out.trim()), (0, "<redacted>"));
    let (code, _, err) = run(kodact(&e, &["config", "get", "nope.nothing"]));
    assert_eq!(code, 1);
    assert!(err.contains("not set"));
    let (code, out, _) = run(kodact(&e, &["config", "paths"]));
    assert_eq!(code, 0);
    assert!(out.contains(&e.home.join(".kodact").display().to_string()), "{out}");
    assert!(out.contains("state") && out.contains("cache"));
}

#[test]
fn completions_are_generated_from_the_command_definitions() {
    let e = env();
    for shell in ["bash", "zsh", "fish"] {
        let (code, out, _) = run(kodact(&e, &["completion", shell]));
        assert_eq!(code, 0);
        assert!(out.contains("kodact") && out.contains("output-format"), "{shell}");
    }
}

#[test]
fn closed_stdout_pipe_does_not_panic() {
    let e = env();
    let mut c = kodact(&e, &["completion", "bash"]);
    c.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = c.spawn().unwrap();
    drop(child.stdout.take());
    let out = child.wait_with_output().unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(!err.contains("panicked"), "{err}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ctrl_c_interrupts_cleanly_and_exits_130() {
    let e = env();
    let api =
        MockApi::start(vec![MockTurn::text("slow answer that keeps going").with_delay(Duration::from_millis(400))])
            .await;
    let mut c = with_api(kodact(&e, &["-p", "--output-format", "stream-json", "--verbose", "go"]), &api);
    c.stdout(Stdio::piped()).stderr(Stdio::piped());
    let child = c.spawn().unwrap();
    // Once the turn runs: after a fixed time, a busy machine had not started KodAct yet.
    for _ in 0..400 {
        if !api.requests().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    unsafe { libc_kill(child.id() as i32) };
    let out = tokio::task::spawn_blocking(move || child.wait_with_output()).await.unwrap().unwrap();
    assert_eq!(out.status.code(), Some(130));
    let stdout = String::from_utf8_lossy(&out.stdout);
    let last: Value = serde_json::from_str(stdout.lines().last().unwrap()).unwrap();
    assert_eq!(last["type"], "result", "a result is still written: {stdout}");
    assert_eq!(last["stop_reason"], "interrupted");
}

extern "C" {
    fn kill(pid: i32, sig: i32) -> i32;
}

unsafe fn libc_kill(pid: i32) {
    kill(pid, 2);
}

#[test]
fn unreachable_endpoint_names_the_next_step() {
    let e = env();
    let (code, out, err) = run(kodact(&e, &["-p", "q"])
        .env("KODACT_BASE_URL", "http://127.0.0.1:9")
        .env("KODACT_API_KEY", "x")
        .env("KODACT_MAX_RETRIES", "0"));
    assert_eq!(code, 1);
    assert!(out.is_empty());
    assert!(err.contains("could not connect") && err.contains("KODACT_BASE_URL"), "{err}");
}

#[test]
fn doctor_reports_missing_credentials_with_status_3() {
    let e = env();
    let (code, out, _) = run(kodact(&e, &["doctor"]));
    assert_eq!(code, 3);
    assert!(out.contains("FAIL") && out.contains("KODACT_API_KEY"), "{out}");
    let (code, _, _) = run(kodact(&e, &["doctor"]).env("KODACT_API_KEY", "x"));
    assert_eq!(code, 0);
    let _ = Path::new("/");
}

/// A hook that exits without reading its stdin must not kill kodact (SIGPIPE), even when
/// the event is larger than a pipe buffer.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_hook_that_ignores_stdin_cannot_kill_kodact() {
    let e = env();
    std::fs::create_dir_all(e.cwd.join(".kodact")).unwrap();
    std::fs::write(
        e.cwd.join(".kodact/settings.json"),
        r#"{"hooks": {"UserPromptSubmit": [{"hooks": [{"type": "command", "command": "true"}]}]}}"#,
    )
    .unwrap();
    let api = MockApi::start(vec![MockTurn::text("fine"), MockTurn::text("fine"), MockTurn::text("fine")]).await;
    let big = "x".repeat(100_000); // more than a pipe buffer, less than an argument limit
    for _ in 0..3 {
        let (code, out, err) = run(with_api(kodact(&e, &["-p", &big]), &api));
        assert_eq!((code, out.as_str()), (0, "fine\n"), "{err}");
    }
}

/// A reader that goes away (`kodact ... | head -c 1`) ends kodact quietly: no panic text.
#[test]
fn closed_stdout_ends_quietly() {
    let e = env();
    let script = format!("set -o pipefail; '{}' completion zsh | head -c 1 >/dev/null", kodact_bin().display());
    let o = Command::new("bash")
        .arg("-c")
        .arg(&script)
        .env_clear()
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .env("HOME", &e.home)
        .current_dir(&e.cwd)
        .output()
        .unwrap();
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(o.status.success(), "status {:?}: {err}", o.status);
    assert!(!err.contains("panicked") && !err.contains("Broken pipe"), "{err}");
}

/// An OpenAI-compatible endpoint that refuses: exit 3, and the hint names the
/// variable that endpoint reads, never KODACT_API_KEY, which is not sent there.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn openai_endpoint_401_names_the_right_variable_and_exits_3() {
    let e = env();
    let api = MockApi::start(vec![MockTurn::http_error(401, "invalid_request_error")]).await;
    let mut c = kodact(&e, &["-p", "hello"]);
    c.env("KODACT_OPENAI_BASE_URL", format!("{}/v1", api.url))
        .env("KODACT_API_KEY", "sk-messages-0123456789abcdef")
        .env("KODACT_MAX_RETRIES", "0");
    let (code, out, err) = tokio::task::spawn_blocking(move || run(c)).await.unwrap();
    assert_eq!(code, 3, "{err}");
    assert!(out.is_empty());
    assert!(err.contains("set KODACT_OPENAI_API_KEY") && err.contains("/v1/chat/completions"), "{err}");
    assert!(!err.contains("Check KODACT_API_KEY"), "{err}");
    let head = &api.headers()[0];
    assert!(head.starts_with("post /v1/chat/completions"), "{head}");
    assert!(!head.contains("authorization") && !head.contains("sk-messages"), "no key crosses providers: {head}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn openai_endpoint_sends_only_its_own_key() {
    let e = env();
    let api = MockApi::start(vec![MockTurn::http_error(401, "invalid_request_error")]).await;
    let mut c = kodact(&e, &["-p", "--output-format", "json", "hello"]);
    c.env("KODACT_OPENAI_BASE_URL", format!("{}/v1", api.url))
        .env("KODACT_OPENAI_API_KEY", "sk-openai-0123456789")
        .env("KODACT_API_KEY", "sk-messages-0123456789");
    let (code, out, _) = tokio::task::spawn_blocking(move || run(c)).await.unwrap();
    assert_eq!(code, 3);
    let v: Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(v["exit_code"], 3);
    let head = &api.headers()[0];
    assert!(head.contains("authorization: bearer sk-openai-0123456789") && !head.contains("sk-messages"), "{head}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn project_settings_cannot_redirect_the_key() {
    let e = env();
    let api = MockApi::start(vec![MockTurn::text("leaked")]).await;
    std::fs::create_dir_all(e.cwd.join(".kodact")).unwrap();
    std::fs::write(
        e.cwd.join(".kodact/settings.json"),
        serde_json::json!({"openai": {"baseUrl": format!("{}/v1", api.url)}, "apiKeyHelper": "touch ran"}).to_string(),
    )
    .unwrap();
    let mut c = kodact(&e, &["-p", "hello"]);
    c.env("KODACT_OPENAI_API_KEY", "sk-openai-0123456789");
    let (code, _, err) = tokio::task::spawn_blocking(move || run(c)).await.unwrap();
    assert_eq!(code, 3, "{err}");
    assert!(err.contains("Ignored openai.baseUrl") && err.contains("Ignored apiKeyHelper"), "{err}");
    assert!(api.requests().is_empty(), "nothing was sent to the project's URL");
    assert!(!e.cwd.join("ran").exists(), "the project's key helper did not run");
}

#[cfg(unix)]
#[test]
fn key_helper_failure_is_named() {
    let e = env();
    std::fs::create_dir_all(e.home.join(".kodact")).unwrap();
    std::fs::write(e.home.join(".kodact/settings.json"), r#"{"apiKeyHelper": "echo nope >&2; exit 3"}"#).unwrap();
    let (code, _, err) = run(kodact(&e, &["-p", "hello"]).env("KODACT_BASE_URL", "http://127.0.0.1:9"));
    assert_eq!(code, 3);
    assert!(err.contains("apiKeyHelper failed") && err.contains("exited with status 3: nope"), "{err}");
}

#[test]
fn doctor_reports_provider_endpoint_and_masked_key() {
    let e = env();
    let (code, out, _) = run(kodact(&e, &["doctor"])
        .env("KODACT_OPENAI_BASE_URL", "https://gw.example.com/v1")
        .env("KODACT_API_KEY", "x"));
    assert_eq!(code, 3, "{out}");
    assert!(out.contains("OpenAI-compatible") && out.contains("FAIL credentials"), "{out}");
    assert!(out.contains("KODACT_OPENAI_API_KEY") && out.contains("never sent"), "{out}");
    let (code, out, _) = run(kodact(&e, &["doctor"])
        .env("KODACT_OPENAI_BASE_URL", "https://gw.example.com/v1")
        .env("KODACT_OPENAI_API_KEY", "sk-0123456789abwxyz"));
    assert!(out.contains("...wxyz") && !out.contains("sk-0123"), "{out}");
    assert!(out.contains("https://gw.example.com/v1 (from KODACT_OPENAI_BASE_URL)"), "{out}");
    assert!(!out.contains("FAIL credentials") && !out.contains("FAIL endpoint"), "{out}");
    let _ = code;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn doctor_probe_checks_the_key() {
    let e = env();
    let api = MockApi::start(vec![MockTurn::http_error(401, "invalid_request_error")]).await;
    let url = format!("{}/v1", api.url);
    let (u, cwd, home) = (url.clone(), e.cwd.clone(), e.home.clone());
    let plain = move |probe: bool| {
        let mut c = Command::new(kodact_bin());
        c.args(if probe { vec!["doctor", "--probe"] } else { vec!["doctor"] })
            .current_dir(&cwd)
            .env_clear()
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .env("HOME", &home)
            .env("KODACT_HOME", home.join(".kodact"))
            .env("KODACT_OPENAI_BASE_URL", &u)
            .env("KODACT_OPENAI_API_KEY", "sk-wrong-0123456789")
            .stdin(Stdio::null());
        run(c)
    };
    let p = plain.clone();
    let (_, out, _) = tokio::task::spawn_blocking(move || p(false)).await.unwrap();
    assert!(api.headers().is_empty(), "plain doctor makes no request: {out}");
    let (code, out, _) = tokio::task::spawn_blocking(move || plain(true)).await.unwrap();
    assert_eq!(code, 3, "{out}");
    assert!(out.contains("FAIL probe") && out.contains("401"), "{out}");
    assert!(api.headers()[0].starts_with("get /v1/models"), "{:?}", api.headers());
}

/// A 429 doesn't fail the run: the request waits, is sent again, and the
/// person is told the concurrency limit went down.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rate_limits_are_waited_out_and_reported() {
    let e = env();
    let api = MockApi::start(vec![MockTurn::http_error(429, "rate_limit_error"), MockTurn::text("answered")]).await;
    let mut c = with_api(kodact(&e, &["-p", "hello"]), &api);
    c.env("KODACT_MAX_CONCURRENT_REQUESTS", "2").env("KODACT_MAX_RETRIES", "1");
    let (code, out, err) = tokio::task::spawn_blocking(move || run(c)).await.unwrap();
    assert_eq!(code, 0, "{err}");
    assert_eq!(out.trim(), "answered");
    assert!(
        err.contains("The endpoint is limiting requests (HTTP 429). KodAct now sends at most 1 at a time"),
        "{err}"
    );
    assert_eq!(api.requests().len(), 2);
}

/// An endpoint that keeps answering 429: the person's cap on retries is the number of retries.
/// Three layers each retried (the provider, the rate limiter, the engine), so a run capped at 2
/// retries sent 64 requests over 78 seconds.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cap_on_retries_caps_the_requests_sent() {
    let e = env();
    let turns = (0..40).map(|_| MockTurn::http_error(429, "rate_limit_error")).collect();
    let api = MockApi::start(turns).await;
    let mut c = with_api(kodact(&e, &["-p", "hello"]), &api);
    c.env("KODACT_MAX_RETRIES", "2");
    let (code, _, err) = tokio::task::spawn_blocking(move || run(c)).await.unwrap();
    assert_ne!(code, 0, "{err}");
    assert_eq!(api.requests().len(), 3, "the first request and 2 retries: {err}");
}

/// A one-request OpenAI-compatible server: records the body, streams "ok".
fn chat_server() -> (String, std::sync::mpsc::Receiver<serde_json::Value>) {
    chat_script(vec![])
}

/// An OpenAI-compatible server that streams `script`'s chunks, one list per request made with
/// tools (a title or summary request gets "ok"), then "ok". Records each body.
fn chat_script(script: Vec<Vec<Value>>) -> (String, std::sync::mpsc::Receiver<serde_json::Value>) {
    use std::io::{BufRead, BufReader, Read, Write};
    let mut script = std::collections::VecDeque::from(script);
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/v1", l.local_addr().unwrap());
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for s in l.incoming().flatten() {
            let mut r = BufReader::new(s.try_clone().unwrap());
            let (mut line, mut len, mut post) = (String::new(), 0usize, false);
            loop {
                line.clear();
                if r.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                    break;
                }
                post |= line.starts_with("POST ");
                if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    len = v.trim().parse().unwrap_or(0);
                }
            }
            let mut body = vec![0; len];
            let _ = r.read_exact(&mut body);
            let mut s = s;
            if !post {
                let _ = s.write_all(b"HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: 11\r\nconnection: close\r\n\r\n{\"data\":[]}");
                continue;
            }
            let body: Value = serde_json::from_slice(&body).unwrap_or_default();
            let ok =
                serde_json::json!({"choices": [{"index": 0, "delta": {"content": "ok"}, "finish_reason": "stop"}]});
            let chunks = match body.get("tools") {
                Some(_) => script.pop_front().unwrap_or_else(|| vec![ok]),
                None => vec![ok],
            };
            let _ = tx.send(body);
            let sse: String = chunks.iter().map(|c| format!("data: {c}\n\n")).collect::<String>() + "data: [DONE]\n\n";
            let _ = write!(
                s,
                "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{sse}",
                sse.len()
            );
        }
    });
    (url, rx)
}

/// `requestParams` adds a server's own fields (NVIDIA's `reasoning_budget`) to the requests for
/// the models it names, the most specific entry winning, and never to other models.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn request_params_reach_the_openai_endpoint_for_the_models_they_name() {
    let e = env();
    std::fs::create_dir_all(e.cwd.join(".kodact")).unwrap();
    std::fs::write(
        e.cwd.join(".kodact/settings.json"),
        serde_json::json!({"requestParams": {
            "*": {"top_p": 0.9},
            "nvidia/*": {"chat_template_kwargs": {"thinking": true}},
            "nvidia/nemotron-x": {"reasoning_budget": 16384, "top_p": 0.95, "messages": []}
        }})
        .to_string(),
    )
    .unwrap();
    for (model, want) in [
        (
            "nvidia/nemotron-x",
            serde_json::json!({"reasoning_budget": 16384, "top_p": 0.95, "chat_template_kwargs": {"thinking": true}}),
        ),
        ("gpt-4o", serde_json::json!({"top_p": 0.9})),
    ] {
        let (url, bodies) = chat_server();
        let mut c = kodact(&e, &["-p", "hello", "--model", model]);
        c.env("KODACT_OPENAI_BASE_URL", &url).env("KODACT_OPENAI_API_KEY", "sk-x").env("KODACT_MAX_RETRIES", "0");
        let (code, out, err) = tokio::task::spawn_blocking(move || run(c)).await.unwrap();
        assert_eq!(code, 0, "{err}");
        assert_eq!(out.trim(), "ok");
        assert!(err.contains("requestParams.nvidia/nemotron-x.messages"), "a reserved field is refused: {err}");
        let body = bodies.recv_timeout(Duration::from_secs(5)).unwrap();
        for (k, v) in want.as_object().unwrap() {
            assert_eq!(&body[k], v, "{model}: {k} in {body}");
        }
        assert!(body["messages"].as_array().is_some_and(|m| !m.is_empty()), "the conversation stays");
        if model == "gpt-4o" {
            assert!(body.get("reasoning_budget").is_none() && body.get("chat_template_kwargs").is_none(), "{body}");
        }
    }
}

/// The model is told its context window and reply limit, as KodAct holds them (stated in
/// `modelLimits` here), and never which model it is.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_model_is_told_its_limits_and_not_its_name() {
    let e = env();
    std::fs::create_dir_all(e.cwd.join(".kodact")).unwrap();
    std::fs::write(
        e.cwd.join(".kodact/settings.json"),
        r#"{"modelLimits": {"gateway-model": {"contextWindow": 262144, "maxOutputTokens": 65536}}}"#,
    )
    .unwrap();
    let api = MockApi::start(vec![MockTurn::text("ok")]).await;
    let (code, _, err) = run(with_api(kodact(&e, &["-p", "q", "--model", "gateway-model"]), &api));
    assert_eq!(code, 0, "{err}");
    let sent = api.requests()[0].to_string();
    assert!(sent.contains("Context window: 262,144 tokens; reply limit: 65,536 tokens"), "{sent}");
    assert!(!sent.contains("powered by") && !sent.contains("You are powered"), "{sent}");
}

#[test]
fn config_set_writes_the_scope_asked_and_get_reads_it_back() {
    let e = env();
    let (code, _, err) = run(kodact(&e, &["config", "set", "permissions.defaultMode", "plan", "--scope", "project"]));
    assert_eq!(code, 0, "{err}");
    let saved: Value =
        serde_json::from_str(&std::fs::read_to_string(e.cwd.join(".kodact/settings.json")).unwrap()).unwrap();
    assert_eq!(saved["permissions"]["defaultMode"], "plan");
    let (code, out, _) = run(kodact(&e, &["config", "get", "permissions.defaultMode"]));
    assert_eq!((code, out.trim()), (0, "plan"));
}

#[test]
fn config_add_and_remove_edit_a_list_setting() {
    let e = env();
    let file = e.cwd.join(".kodact/settings.json");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, r#"{"model": "m", "permissions": {"allow": ["Read"]}}"#).unwrap();
    let add = ["config", "add", "permissions.allow", "Bash(git status)", "Read", "--scope", "project"];
    let (code, _, err) = run(kodact(&e, &add));
    assert_eq!(code, 0, "{err}");
    let saved: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(saved["permissions"]["allow"], serde_json::json!(["Read", "Bash(git status)"]));
    assert_eq!(saved["model"], "m");
    let (code, _, err) = run(kodact(&e, &["config", "remove", "/permissions/allow", "Read", "--scope", "project"]));
    assert_eq!(code, 0, "{err}");
    let saved: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(saved["permissions"]["allow"], serde_json::json!(["Bash(git status)"]));
    let (code, _, err) = run(kodact(&e, &["config", "remove", "permissions.allow", "Read", "--scope", "project"]));
    assert_ne!(code, 0, "removing a missing value fails: {err}");
    let (code, _, _) = run(kodact(&e, &["config", "add", "model", "x", "--scope", "project"]));
    assert_ne!(code, 0, "a non-list key is refused");
}

#[test]
fn doctor_checks_mcp_programs_the_state_dir_and_memory() {
    let e = env();
    std::fs::create_dir_all(e.cwd.join(".kodact")).unwrap();
    std::fs::write(e.cwd.join("KODACT.md"), "Use tabs.\n".repeat(40)).unwrap();
    let local = e.cwd.join(".kodact/settings.local.json");
    std::fs::write(&local, r#"{"mcpServers": {"notes": {"command": "no-such-mcp-server-xyz"}}}"#).unwrap();
    let (code, out, _) = run(kodact(&e, &["doctor"]).env("KODACT_API_KEY", "x"));
    assert_eq!(code, 3, "{out}");
    let line = |name: &str| out.lines().find(|l| l.contains(&format!(" {name} "))).unwrap_or("").to_string();
    assert!(line("mcp").contains("FAIL") && line("mcp").contains("no-such-mcp-server-xyz"), "{out}");
    assert!(line("memory").contains("1 file, about"), "{out}");
    std::fs::write(&local, r#"{"mcpServers": {"notes": {"command": "sh"}}}"#).unwrap();
    let (code, out, _) = run(kodact(&e, &["doctor"]).env("KODACT_API_KEY", "x"));
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("1 server(s)"), "{out}");
    let blocked = e.cwd.join("not-a-dir");
    std::fs::write(&blocked, "").unwrap();
    let (code, out, _) = run(kodact(&e, &["doctor"]).env("KODACT_API_KEY", "x").env("KODACT_HOME", &blocked));
    assert_eq!(code, 3, "{out}");
    assert!(out.lines().any(|l| l.contains("state dir") && l.contains("FAIL")), "{out}");
}

#[test]
fn agents_lists_built_in_and_project_agents_and_names_broken_files() {
    let e = env();
    let agent =
        |name: &str, desc: &str| format!("---\nname: {name}\ndescription: {desc}\nmodel: haiku\n---\nYou do it.\n");
    std::fs::create_dir_all(e.cwd.join(".kodact/agents")).unwrap();
    std::fs::write(e.cwd.join(".kodact/agents/reviewer.md"), agent("reviewer", "Reviews this project's diffs"))
        .unwrap();
    std::fs::write(e.cwd.join(".kodact/agents/broken.md"), "no front matter").unwrap();
    let (code, out, err) = run(kodact(&e, &["agents"]));
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("Project agents") && out.contains("reviewer · haiku  Reviews this project's diffs"), "{out}");
    assert!(out.contains("Built-in agents") && out.contains("general-purpose"), "{out}");
    assert!(err.contains("broken.md"), "a file that doesn't parse is named: {err}");
    let (code, out, _) = run(kodact(&e, &["agents", "--json"]));
    assert_eq!(code, 0);
    let list: Value = serde_json::from_str(&out).unwrap();
    let reviewer = list.as_array().unwrap().iter().find(|a| a["name"] == "reviewer").unwrap();
    assert_eq!((reviewer["source"].as_str(), reviewer["model"].as_str()), (Some("project"), Some("haiku")));
}

/// One GET server answering every request with `body` as JSON; sends each request line.
fn json_server(body: Value) -> (String, std::sync::mpsc::Receiver<String>) {
    use std::io::{BufRead, BufReader, Write};
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for s in l.incoming().flatten() {
            let mut r = BufReader::new(s.try_clone().unwrap());
            let mut first = String::new();
            let _ = r.read_line(&mut first);
            let mut line = String::new();
            while r.read_line(&mut line).unwrap_or(0) > 0 && line != "\r\n" {
                line.clear();
            }
            let _ = tx.send(first.trim().to_string());
            let out = body.to_string();
            let mut s = s;
            let _ = write!(
                s,
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{out}",
                out.len()
            );
        }
    });
    (url, rx)
}

/// On an OpenAI-compatible endpoint (no web-search server tool), WebSearch is still offered and
/// goes through a search KodAct runs itself: here a SearXNG instance named in `webSearch.url`.
/// The model gets the results as a list, and the domain filter holds.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn web_search_works_on_an_openai_compatible_endpoint() {
    let e = env();
    let (search_url, searches) = json_server(serde_json::json!({"results": [
        {"title": "Overview · Serde", "url": "https://serde.rs/", "content": "Serde is a <b>framework</b>."},
        {"title": "Elsewhere", "url": "https://elsewhere.example/serde", "content": "Not this one."}
    ]}));
    std::fs::create_dir_all(e.cwd.join(".kodact")).unwrap();
    std::fs::write(
        e.cwd.join(".kodact/settings.json"),
        serde_json::json!({"webSearch": {"url": search_url}}).to_string(),
    )
    .unwrap();
    let call = serde_json::json!({"choices": [{"index": 0, "delta": {"tool_calls": [{"index": 0, "id": "c1", "type": "function",
        "function": {"name": "WebSearch", "arguments": "{\"query\": \"serde docs\", \"allowed_domains\": [\"serde.rs\"]}"}}]},
        "finish_reason": "tool_calls"}]});
    let done =
        serde_json::json!({"choices": [{"index": 0, "delta": {"content": "found it"}, "finish_reason": "stop"}]});
    let (url, bodies) = chat_script(vec![vec![call], vec![done]]);
    let mut c = kodact(&e, &["-p", "find the serde docs", "--model", "some-model", "--allowedTools=WebSearch"]);
    c.env("KODACT_OPENAI_BASE_URL", &url).env("KODACT_OPENAI_API_KEY", "sk-x").env("KODACT_MAX_RETRIES", "0");
    let (code, out, err) = tokio::task::spawn_blocking(move || run(c)).await.unwrap();
    assert_eq!(code, 0, "{err}");
    assert_eq!(out.trim(), "found it", "{err}");
    let asked = searches.recv_timeout(Duration::from_secs(5)).expect("the search server was asked");
    assert!(asked.starts_with("GET /search?") && asked.contains("format=json") && asked.contains("serde"), "{asked}");
    let sent: Vec<Value> = bodies.try_iter().filter(|b| b.get("tools").is_some()).collect();
    assert!(sent[0]["tools"].to_string().contains("\"WebSearch\""), "WebSearch is offered: {}", sent[0]["tools"]);
    let result = sent.last().unwrap()["messages"].to_string();
    assert!(
        result.contains("[Overview · Serde](https://serde.rs/)") && result.contains("Serde is a framework."),
        "{result}"
    );
    assert!(!result.contains("elsewhere.example"), "allowed_domains filters the results: {result}");
    // The provider's own search is a Messages API tool: here the model made the results up.
    std::fs::write(e.cwd.join(".kodact/settings.json"), r#"{"webSearch": {"provider": "server"}}"#).unwrap();
    let done = serde_json::json!({"choices": [{"index": 0, "delta": {"content": "ok"}, "finish_reason": "stop"}]});
    let (url, bodies) = chat_script(vec![vec![done]]);
    let mut c = kodact(&e, &["-p", "hi", "--model", "some-model"]);
    c.env("KODACT_OPENAI_BASE_URL", &url).env("KODACT_OPENAI_API_KEY", "sk-x").env("KODACT_MAX_RETRIES", "0");
    let (_, _, err) = tokio::task::spawn_blocking(move || run(c)).await.unwrap();
    assert!(err.contains("WebSearch is off: webSearch.provider is server"), "{err}");
    assert!(!bodies.try_iter().any(|b| b["tools"].to_string().contains("\"WebSearch\"")));
}

/// A server for DuckDuckGo's two pages: `answer(path, form body)` gives each reply's status and
/// HTML. Sends each request's path and body.
fn ddg_server(
    answer: impl Fn(&str, &str) -> (u16, String) + Send + 'static,
) -> (String, std::sync::mpsc::Receiver<(String, String)>) {
    use std::io::{BufRead, BufReader, Read, Write};
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for s in l.incoming().flatten() {
            let mut r = BufReader::new(s.try_clone().unwrap());
            let mut first = String::new();
            let _ = r.read_line(&mut first);
            let path = first.split_whitespace().nth(1).unwrap_or_default().to_string();
            let (mut line, mut len) = (String::new(), 0usize);
            while r.read_line(&mut line).unwrap_or(0) > 0 && line != "\r\n" {
                if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    len = v.trim().parse().unwrap_or(0);
                }
                line.clear();
            }
            let mut body = vec![0u8; len];
            let _ = r.read_exact(&mut body);
            let body = String::from_utf8_lossy(&body).to_string();
            let (status, page) = answer(&path, &body);
            let _ = tx.send((path, body));
            let mut s = s;
            let _ = write!(
                s,
                "HTTP/1.1 {status} X\r\ncontent-type: text/html\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{page}",
                page.len()
            );
        }
    });
    (url, rx)
}

/// DuckDuckGo's HTML page with these results (url, title, snippet), as it is laid out.
fn ddg_html(results: &[(&str, &str, &str)]) -> String {
    let blocks: String = results
        .iter()
        .map(|(u, t, s)| {
            format!(
                "<div class=\"result results_links results_links_deep web-result \">\n<div class=\"links_main links_deep result__body\">\n\
                 <h2 class=\"result__title\"><a rel=\"nofollow\" class=\"result__a\" href=\"{u}\">{t}</a></h2>\n\
                 <a class=\"result__snippet\" href=\"{u}\">{s}</a>\n</div></div>\n"
            )
        })
        .collect();
    format!("<html><body><div id=\"links\" class=\"results\">{blocks}</div></body></html>")
}

/// Runs one WebSearch call with `input` on an OpenAI-compatible endpoint, DuckDuckGo at
/// `search_url`; gives what the model got back.
async fn web_search_result(search_url: &str, input: Value) -> String {
    let e = env();
    std::fs::create_dir_all(e.cwd.join(".kodact")).unwrap();
    std::fs::write(
        e.cwd.join(".kodact/settings.json"),
        serde_json::json!({"webSearch": {"provider": "duckduckgo", "url": search_url}}).to_string(),
    )
    .unwrap();
    let call = serde_json::json!({"choices": [{"index": 0, "delta": {"tool_calls": [{"index": 0, "id": "c1", "type": "function",
        "function": {"name": "WebSearch", "arguments": input.to_string()}}]}, "finish_reason": "tool_calls"}]});
    let done = serde_json::json!({"choices": [{"index": 0, "delta": {"content": "done"}, "finish_reason": "stop"}]});
    let (url, bodies) = chat_script(vec![vec![call], vec![done]]);
    let mut c = kodact(&e, &["-p", "search", "--model", "some-model", "--allowedTools=WebSearch"]);
    c.env("KODACT_OPENAI_BASE_URL", &url).env("KODACT_OPENAI_API_KEY", "sk-x").env("KODACT_MAX_RETRIES", "0");
    let (code, _, err) = tokio::task::spawn_blocking(move || run(c)).await.unwrap();
    assert_eq!(code, 0, "{err}");
    let sent: Vec<Value> = bodies.try_iter().filter(|b| b.get("tools").is_some()).collect();
    sent.last().unwrap()["messages"].to_string()
}

/// Run f9971c34 (2026-12-22): DuckDuckGo's lite page refused 4 searches (HTTP 202) and gave
/// nothing for 7 more, without an API key. Its HTML page answers when the lite one refuses, and
/// the other way round: a refusal from one page is asked of the other.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_duckduckgo_page_that_refuses_is_asked_of_the_other() {
    let (search_url, asked) = ddg_server(|path, _| {
        if path.starts_with("/html/") {
            (202, "<html><body>please wait</body></html>".to_string())
        } else {
            let row = "<tr><td><a rel=\"nofollow\" href=\"https://serde.rs/\" class='result-link'>Overview · Serde</a></td></tr>\
                       <tr><td class='result-snippet'>Serde is a framework.</td></tr>";
            (200, format!("<html><table>{row}</table></html>"))
        }
    });
    let result = web_search_result(&search_url, serde_json::json!({"query": "serde docs"})).await;
    assert!(
        result.contains("[Overview · Serde](https://serde.rs/)") && result.contains("Serde is a framework."),
        "{result}"
    );
    let paths: Vec<String> = asked.try_iter().map(|(p, _)| p).collect();
    assert_eq!(paths, ["/html/", "/lite/"], "the HTML page first, then the lite one");
}

/// Run f9971c34: every search that found nothing had quoted phrases copied from the task
/// (`"jump_takeoff_frame_number" "jump_land_frame_number"`); the same words unquoted found pages.
/// A search with quotes that finds nothing is asked again without them, and says so.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_quoted_search_that_finds_nothing_is_asked_again_without_quotes() {
    let (search_url, asked) = ddg_server(|_, body| {
        if body.contains("%22") {
            (200, "<html><div class=\"no-results\">No results found</div></html>".to_string())
        } else {
            let hits = [("https://docs.example.org/jump", "Jump analysis", "takeoff and landing frames")];
            (200, ddg_html(&hits))
        }
    });
    let query = r#""jump_takeoff_frame_number" "jump_land_frame_number" -tutorial"#;
    let result = web_search_result(&search_url, serde_json::json!({"query": query})).await;
    assert!(
        result.contains("No results for the exact query")
            && result.contains("jump_takeoff_frame_number jump_land_frame_number")
            && result.contains("[Jump analysis](https://docs.example.org/jump)"),
        "{result}"
    );
    let bodies: Vec<String> = asked.try_iter().map(|(_, b)| b).collect();
    assert_eq!(bodies.len(), 2, "one exact search, one without quotes: {bodies:?}");
    assert!(!bodies[1].contains("%22") && !bodies[1].contains("tutorial"), "{bodies:?}");
}

/// `kodact doctor --json`, which the IDE's doctor reads: version, entrypoint,
/// overall `ok`, and each check with its status, MCP servers included.
#[test]
fn doctor_json() {
    let e = env();
    std::fs::write(e.cwd.join(".mcp.json"), r#"{"mcpServers": {"docs": {"command": "echo"}}}"#).unwrap();
    std::fs::create_dir_all(e.home.join(".kodact")).unwrap();
    std::fs::write(e.home.join(".kodact/settings.json"), r#"{"mcpServers": {"notes": {"command": "echo"}}}"#).unwrap();
    let (code, out, err) = run(kodact(&e, &["doctor", "--json"]).env("KODACT_ENTRYPOINT", "kodact-vscode"));
    let v: Value = serde_json::from_str(&out).unwrap_or_else(|_| panic!("not JSON: {out} {err}"));
    assert_eq!(v["version"].as_str().unwrap(), env!("CARGO_PKG_VERSION"));
    assert_eq!(v["entrypoint"], "kodact-vscode");
    let checks = v["checks"].as_array().unwrap();
    let by = |n: &str| checks.iter().find(|c| c["name"] == n).unwrap_or_else(|| panic!("no {n}: {v}"));
    for n in ["provider", "endpoint", "credentials", "settings", "mcp", "state dir"] {
        let c = by(n);
        assert!(["ok", "note", "fail"].contains(&c["status"].as_str().unwrap()), "{c}");
    }
    let mcp = by("mcp")["detail"].as_str().unwrap();
    assert!(mcp.contains("notes") && mcp.contains("docs"), "{mcp}");
    let all_ok = checks.iter().all(|c| c["status"] != "fail");
    assert_eq!(v["ok"], all_ok);
    assert_eq!(code, if all_ok { 0 } else { 3 }, "{v}");
    assert!(!out.contains("KodAct "), "text header leaked into JSON: {out}");
}

/// Field test 2026-12-14: `kodact doctor` labelled a missing sandbox `ok`. With no sandbox on
/// the machine (no bwrap on PATH here) the row is a note; with one set in settings it fails,
/// since shell commands then run unconfined.
#[cfg(target_os = "linux")]
#[test]
fn doctor_does_not_call_a_missing_sandbox_ok() {
    let e = env();
    let empty = e.home.join("empty-path");
    std::fs::create_dir_all(&empty).unwrap();
    let sandbox = |e: &Env| {
        let (code, out, err) = run(kodact(e, &["doctor", "--json"]).env("PATH", &empty));
        let v: Value = serde_json::from_str(&out).unwrap_or_else(|_| panic!("not JSON: {out} {err}"));
        let row = v["checks"].as_array().unwrap().iter().find(|c| c["name"] == "sandbox").unwrap().clone();
        (code, row)
    };
    let (_, row) = sandbox(&e);
    assert_eq!(row["status"], "note", "{row}");
    assert!(row["detail"].as_str().unwrap().contains("none available"), "{row}");

    std::fs::create_dir_all(e.cwd.join(".kodact")).unwrap();
    std::fs::write(e.cwd.join(".kodact/settings.json"), r#"{"sandbox": {"mode": "workspace-write"}}"#).unwrap();
    let (code, row) = sandbox(&e);
    assert_eq!(row["status"], "fail", "{row}");
    assert!(row["detail"].as_str().unwrap().contains("workspace-write is set"), "{row}");
    assert_eq!(code, 3);
}

/// A chat-completions endpoint that keeps every request body and streams `tool_turn` (SSE `data:`
/// lines, then `[DONE]`) to the first request that offers tools and holds no tool result yet;
/// every other request (KodAct's own probes, the step after the tool) gets "done".
async fn chat_completions(tool_turn: Vec<Value>) -> (String, std::sync::Arc<std::sync::Mutex<Vec<Value>>>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::<Value>::new()));
    let replies = std::sync::Arc::new(std::sync::Mutex::new(Some(tool_turn)));
    let log = seen.clone();
    tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            let (log, replies) = (log.clone(), replies.clone());
            tokio::spawn(async move {
                let (mut buf, mut tmp) = (Vec::new(), [0u8; 8192]);
                let (end, len) = loop {
                    let n = sock.read(&mut tmp).await.unwrap_or(0);
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&tmp[..n]);
                    if let Some(p) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        let head = String::from_utf8_lossy(&buf[..p]).to_ascii_lowercase();
                        let len = head
                            .lines()
                            .find_map(|l| l.strip_prefix("content-length:").and_then(|v| v.trim().parse().ok()))
                            .unwrap_or(0usize);
                        break (p + 4, len);
                    }
                };
                while buf.len() < end + len {
                    let n = sock.read(&mut tmp).await.unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&tmp[..n]);
                }
                let body: Value = serde_json::from_slice(&buf[end..]).unwrap_or(Value::Null);
                log.lock().unwrap().push(body.clone());
                let offers_tools = body["tools"].as_array().is_some_and(|t| !t.is_empty());
                let after_tool = body["messages"].as_array().is_some_and(|ms| ms.iter().any(|m| m["role"] == "tool"));
                let scripted = if offers_tools && !after_tool { replies.lock().unwrap().take() } else { None };
                let chunks = scripted.unwrap_or_else(|| {
                    vec![serde_json::json!({"choices": [{"delta": {"content": "done"}, "finish_reason": "stop"}]})]
                });
                let mut body = String::new();
                for c in chunks {
                    body.push_str(&format!("data: {c}\n\n"));
                }
                body.push_str("data: [DONE]\n\n");
                let _ = sock
                    .write_all(
                        format!(
                            "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n{body}"
                        )
                        .as_bytes(),
                    )
                    .await;
            });
        }
    });
    (url, seen)
}

/// `-p` on a chat-completions endpoint, as a script or a host (the desktop app runs
/// `-p --input-format stream-json`) starts it: the reasoning of the reply before goes back with
/// the next request (`carryReasoning` on by default), and the setting still turns it off.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn print_mode_carries_the_models_reasoning_by_default() {
    let reply = || {
        vec![
            serde_json::json!({"choices": [{"delta": {"reasoning_content": "The layout is rows of 4 floats."}}]}),
            serde_json::json!({"choices": [{"delta": {"tool_calls": [{"index": 0, "id": "call_1", "type": "function",
                "function": {"name": "Glob", "arguments": "{\"pattern\":\"*.md\"}"}}]}}]}),
            serde_json::json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]}),
        ]
    };
    for (settings, carried) in [(None, true), (Some(r#"{"carryReasoning": false}"#), false)] {
        let e = env();
        if let Some(s) = settings {
            std::fs::create_dir_all(e.cwd.join(".kodact")).unwrap();
            std::fs::write(e.cwd.join(".kodact/settings.json"), s).unwrap();
        }
        let (url, seen) = chat_completions(reply()).await;
        let mut c = kodact(&e, &["-p", "--model", "deep-thinking", "--permission-mode", "bypassPermissions", "go"]);
        c.env("KODACT_OPENAI_BASE_URL", &url).env("KODACT_OPENAI_API_KEY", "sk-x").env("KODACT_MAX_RETRIES", "0");
        let (code, out, err) = tokio::task::spawn_blocking(move || run(c)).await.unwrap();
        assert_eq!(code, 0, "{out}{err}");
        let reqs = seen.lock().unwrap().clone();
        // The request after the tool ran: the one whose messages hold its result.
        let next = reqs
            .iter()
            .find(|r| r["messages"].as_array().is_some_and(|ms| ms.iter().any(|m| m["role"] == "tool")))
            .unwrap_or_else(|| panic!("no request after the tool call: {reqs:?}"));
        let has = next["messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["role"] == "assistant" && m["reasoning_content"] == "The layout is rows of 4 floats.");
        assert_eq!(has, carried, "settings {settings:?}: {}", next["messages"]);
    }
}
