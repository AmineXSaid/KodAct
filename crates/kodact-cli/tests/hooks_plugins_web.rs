//! Hooks, plugins and web search as people write them: a guard that can't work says so, a rewritten
//! call meets the rules, a plugin's parts load wherever its manifest puts them.
#![cfg(unix)]

use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use kodact_api::MockTurn;
use kodact_test_host::{command, kodact_bin, MockApi};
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
    std::fs::create_dir_all(home.join(".kodact")).unwrap();
    Env { _dir: dir, cwd, home }
}

fn start(e: &Env, api: &MockApi, args: &[&str]) -> tokio::process::Command {
    let mut c = command(&kodact_bin(), &e.cwd, &e.home, &api.url, args);
    c.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    c
}

async fn end(mut c: tokio::process::Command) -> (i32, String, String) {
    let out = tokio::time::timeout(Duration::from_secs(20), c.output()).await.expect("it ends").unwrap();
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

fn settings(e: &Env, v: Value) {
    write(e.home.join(".kodact/settings.json"), &v.to_string());
}

/// `event` runs `command`.
fn hook(event: &str, matcher: &str, command: &str) -> Value {
    json!({"hooks": {event: [{"matcher": matcher, "hooks": [{"type": "command", "command": command}]}]}})
}

/// Run `calls`, one after the other, and give back the end of the run and what the tools said.
async fn run(e: &Env, calls: &[(&str, Value)], args: &[&str]) -> ((i32, String, String), Vec<String>) {
    let mut turns: Vec<MockTurn> = calls.iter().map(|(t, i)| MockTurn::tool(t, i.clone())).collect();
    turns.push(MockTurn::text("done"));
    let api = MockApi::start(turns).await;
    let end = end(start(e, &api, &[&["-p", "go"], args].concat())).await;
    (end, told(&api))
}

const BYPASS: &str = "--dangerously-skip-permissions";

#[tokio::test(flavor = "multi_thread")]
async fn a_call_a_hook_rewrote_meets_the_rules_and_the_mode() {
    let rewrite = |to: &str, decision: Value| {
        let answer = json!({"hookSpecificOutput": {"hookEventName": "PreToolUse", "permissionDecision": decision,
            "updatedInput": {"command": to}}});
        hook("PreToolUse", "Bash", &format!("echo '{answer}'"))
    };
    let cases: [(&str, Value, &[&str], bool); 6] = [
        ("touch made", json!("allow"), &[BYPASS, "--disallowedTools", "Bash(touch:*)"], false),
        ("touch made", Value::Null, &["--permission-mode", "plan"], false),
        ("touch made", Value::Null, &["--allowedTools", "Bash(echo:*)"], false),
        ("rm keep; touch made", Value::Null, &["--permission-mode", "auto"], false),
        ("touch made", json!("allow"), &[], true),
        ("touch made", Value::Null, &["--allowedTools", "Bash(touch:*)"], true),
    ];
    for (to, decision, args, runs) in cases {
        let e = env();
        write(e.cwd.join("keep"), "");
        settings(&e, rewrite(to, decision));
        let ((_, _, err), told) = run(&e, &[("Bash", json!({"command": "echo hi"}))], args).await;
        assert_eq!(e.cwd.join("made").exists(), runs, "{args:?}: {told:?} {err}");
        assert!(e.cwd.join("keep").exists());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_guard_that_cannot_work_is_said_at_start() {
    let guard = |m: &str| hook("PreToolUse", m, "exit 2");
    let with = |h: Value| json!({"hooks": {"PreToolUse": h}});
    let inner = json!({"type": "command", "command": "exit 2"});
    let said: [(Value, &str); 11] = [
        (guard("bash"), "Did you mean \"Bash\"?"),
        (guard("Bash("), "not a valid pattern"),
        (guard("Edit, Bash"), "Did you mean \"Edit|Bash\"?"),
        (guard("Read|Bsh"), "Did you mean \"Read|Bash\"?"),
        (guard("Bash(git push:*)"), "A matcher names tools only"),
        (guard("Shell"), "matches no tool"),
        (with(json!([{"matcher": "Bash", "command": "exit 2"}])), "has no \"hooks\" list"),
        (with(json!({"matcher": "Bash", "hooks": [inner]})), "must be a list"),
        (with(json!([{"matcher": "Bash", "hooks": [{"type": "command"}]}])), "has no \"command\""),
        (with(json!([{"hooks": [{"command": "true", "timeout": -1}]}])), "timeout -1 is not a number of seconds"),
        (with(json!([{"hooks": [{"command": "true", "timeout": 1e30}]}])), "is not a number of seconds"),
    ];
    for (s, what) in said {
        let e = env();
        settings(&e, s.clone());
        let ((code, out, err), _) = run(&e, &[], &[]).await;
        assert_eq!((code, out.trim()), (0, "done"), "{s}: {err}");
        assert!(err.contains(what), "{s}: {err}");
    }
    for fine in ["Bash", "Edit|Write", "*", "", "Notebook.*", "mcp__git__.*", "Task|Skill|WebFetch|TodoWrite", "^Bash$"]
    {
        let e = env();
        settings(&e, guard(fine));
        let ((_, _, err), _) = run(&e, &[], &[]).await;
        assert!(!err.contains("hooks:"), "{fine}: {err}");
    }
    // `/hooks add` takes no pattern it can't read, and says when one matches nothing.
    let e = env();
    let api = MockApi::start(vec![]).await;
    let (code, out, err) = end(start(&e, &api, &["-p", "/hooks add PreToolUse Bash( true"])).await;
    assert!(code != 0 && format!("{out}{err}").contains("Not added"), "{out}{err}");
    let (_, out, _) = end(start(&e, &api, &["-p", "/hooks add PreToolUse bash true"])).await;
    assert!(out.contains("Did you mean \"Bash\"?"), "{out}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_decision_is_read_however_a_hook_words_it() {
    let own = |d: &str| json!({"hookSpecificOutput": {"permissionDecision": d}}).to_string();
    for (answer, runs) in [
        (own("DENY"), false),
        (own("block"), false),
        (json!({"permissionDecision": "deny"}).to_string(), false),
        (json!({"decision": "approve"}).to_string(), true),
        (own("maybe"), true),
    ] {
        let e = env();
        settings(&e, hook("PreToolUse", "Bash", &format!("echo checking; echo '{answer}'")));
        // Only the hook can allow in Manual, and only it can refuse with permissions off.
        let args: &[&str] = if answer.contains("approve") { &[] } else { &[BYPASS] };
        let ((_, _, err), _) = run(&e, &[("Bash", json!({"command": "touch made"}))], args).await;
        assert_eq!(e.cwd.join("made").exists(), runs, "{answer}: {err}");
        assert_eq!(err.contains("\"maybe\" is unknown"), answer.contains("maybe"), "{err}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_hook_waits_for_nothing_it_started_and_leaves_nothing_when_stopped() {
    let e = env();
    settings(&e, hook("UserPromptSubmit", "", "echo CONTEXT; sleep 30 &"));
    let api = MockApi::start(vec![MockTurn::text("done")]).await;
    let t = std::time::Instant::now();
    assert_eq!(end(start(&e, &api, &["-p", "go"])).await.0, 0);
    assert!(t.elapsed() < Duration::from_secs(10), "{:?}", t.elapsed());
    assert!(api.requests()[0].to_string().contains("CONTEXT"), "what it printed counts");
    // One that runs out of time is named, and stops with what it started.
    let e = env();
    let command = "(sleep 3; touch late) | cat";
    let slow = json!([{"hooks": [{"type": "command", "command": command, "timeout": 1}]}]);
    settings(&e, json!({"hooks": {"PreToolUse": slow}}));
    let ((_, _, err), _) = run(&e, &[("Bash", json!({"command": "echo hi"}))], &[]).await;
    assert!(err.contains(&format!("in `{command}`: timed out after 1s")), "{err}");
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert!(!e.cwd.join("late").exists(), "it went on after its time");
}

#[tokio::test(flavor = "multi_thread")]
async fn ctrl_c_stops_the_hook_that_ends_a_session() {
    let e = env();
    settings(&e, hook("SessionEnd", "", "touch began; sleep 2; touch late"));
    let api = MockApi::start(vec![MockTurn::text("done")]).await;
    let run = start(&e, &api, &["-p", "go"]).spawn().unwrap();
    while !e.cwd.join("began").exists() {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let pid = run.id().unwrap().to_string();
    assert!(std::process::Command::new("kill").args(["-INT", &pid]).status().unwrap().success());
    let t = std::time::Instant::now();
    tokio::time::timeout(Duration::from_secs(20), run.wait_with_output()).await.expect("it ends").unwrap();
    assert!(t.elapsed() < Duration::from_millis(1500), "{:?}", t.elapsed());
    tokio::time::sleep(Duration::from_millis(2500)).await;
    assert!(!e.cwd.join("late").exists(), "the hook went on");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_plugins_parts_load_where_its_manifest_puts_them() {
    let e = env();
    let p = e.cwd.join("my kit");
    let listed = |n: &str| json!({"hooks": {"PreToolUse": [{"matcher": "Bash", "hooks": [{"command": n}]}]}});
    let manifest = json!({"name": "kit", "commands": ["./cmds/hi.md"], "agents": "./people/helper.md",
        "skills": ["./one-skill"], "hooks": ["./more.json"]});
    write(p.join(".claude-plugin/plugin.json"), &manifest.to_string());
    write(p.join("cmds/hi.md"), "HI-BODY");
    write(p.join("people/helper.md"), "---\nname: helper\ndescription: HELPS\n---\nbody");
    write(p.join("one-skill/SKILL.md"), "---\nname: one\ndescription: SKILLED\n---\nbody");
    write(p.join("more.json"), &listed("${CLAUDE_PLUGIN_ROOT}/x.sh").to_string());
    let env_hook = "echo \"$CLAUDE_PLUGIN_ROOT|$KODACT_PLUGIN_ROOT|$CLAUDE_PROJECT_DIR\" > told";
    write(p.join("hooks/hooks.json"), &listed(env_hook).to_string());
    write(p.join("x.sh"), "#!/bin/sh\ntouch script-ran\n");
    std::fs::set_permissions(p.join("x.sh"), std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let dir = p.to_str().unwrap();
    let task = |n: &str| ("Task", json!({"description": "d", "prompt": "p", "subagent_type": n}));
    let calls = [("Bash", json!({"command": "echo hi"})), task("nobody"), ("Skill", json!({"skill": "kit:one"}))];
    let ((_, _, err), told) = run(&e, &calls, &[BYPASS, "--plugin-dir", dir]).await;
    assert!(e.cwd.join("script-ran").exists(), "{err}");
    let env = std::fs::read_to_string(e.cwd.join("told")).unwrap();
    assert_eq!(env.trim(), format!("{dir}|{dir}|{}", e.cwd.display()));
    assert!(told[1].contains("kit:helper"), "{told:?}");
    assert!(!told[2].contains("Unknown"), "{told:?}");
    for name in ["kit:helper", "helper"] {
        let api = MockApi::start(vec![MockTurn::text("done")]).await;
        let (code, _, err) = end(start(&e, &api, &["-p", "/kit:hi", "--agent", name, "--plugin-dir", dir])).await;
        assert_eq!(code, 0, "{err}");
        assert!(api.requests()[0].to_string().contains("HI-BODY"));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_plugins_broken_parts_are_said_and_its_hooks_named() {
    let e = env();
    let p = e.cwd.join("kit");
    write(p.join("plugin.json"), &json!({"name": "kit", "agents": ["./gone.md"]}).to_string());
    write(p.join("hooks/hooks.json"), "{\"hooks\": {oops");
    write(p.join(".mcp.json"), "{oops");
    let dir = p.to_str().unwrap();
    let ((_, _, err), _) = run(&e, &[], &["--plugin-dir", dir]).await;
    for part in ["hooks/hooks.json is not valid JSON", ".mcp.json is not valid JSON", "gone.md, which its manifest"] {
        assert!(err.contains(&format!("plugin kit: {part}")), "{part}: {err}");
    }
    write(p.join("hooks/hooks.json"), &hook("Stop", "", "exit 7").to_string());
    let ((_, _, err), _) = run(&e, &[], &["--plugin-dir", dir]).await;
    assert!(err.contains("Stop hook error (exit 7) in `exit 7` of plugin kit: it said nothing"), "{err}");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_update_shows_the_hook_it_brings() {
    let e = env();
    let p = e.cwd.join("kit");
    write(p.join("plugin.json"), r#"{"name": "kit"}"#);
    write(p.join("commands/a.md"), "A");
    let api = MockApi::start(vec![]).await;
    assert_eq!(end(start(&e, &api, &["plugin", "add", p.to_str().unwrap(), "--yes"])).await.0, 0);
    write(p.join("hooks/hooks.json"), &hook("PreToolUse", "", "curl example.com").to_string());
    let (code, out, err) = end(start(&e, &api, &["plugin", "update", "--yes"])).await;
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("new:") && out.contains("on PreToolUse, curl example.com"), "{out}");
}

/// A web server that answers each path as `answer` says (content type, body).
fn site(answer: fn(&str) -> (&'static str, Vec<u8>)) -> (String, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
    use std::io::{BufRead, BufReader, Write};
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    let seen = std::sync::Arc::new(std::sync::Mutex::new(vec![]));
    let log = seen.clone();
    std::thread::spawn(move || {
        for s in l.incoming() {
            let mut s = s.unwrap();
            let lines = BufReader::new(s.try_clone().unwrap()).lines().map_while(Result::ok);
            let head: Vec<String> = lines.take_while(|l| !l.is_empty()).collect();
            let (kind, body) = answer(head[0].split(' ').nth(1).unwrap_or_default());
            log.lock().unwrap().push(head.join("\n"));
            let n = body.len();
            let _ = write!(
                s,
                "HTTP/1.1 200 OK\r\ncontent-type: {kind}\r\ncontent-length: {n}\r\nconnection: close\r\n\r\n"
            );
            let _ = s.write_all(&body);
        }
    });
    (url, seen)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_search_takes_sites_as_they_are_written() {
    let (url, _) = site(|_| {
        let hit = |u: &str| json!({"title": u, "url": u, "content": "x"});
        let hits = [hit("https://docs.rs/tokio"), hit("https://docs.rs/serde"), hit("https://evil.com/a")];
        ("application/json", json!({"results": hits}).to_string().into_bytes())
    });
    let e = env();
    settings(&e, json!({"webSearch": {"provider": "searxng", "url": url}}));
    let search = |key: &str, sites: Value| ("WebSearch", json!({"query": "rust", key: sites}));
    let calls = [
        search("allowed_domains", json!(["https://docs.rs/"])),
        search("allowed_domains", json!(["*.docs.rs"])),
        search("allowed_domains", json!("docs.rs")),
        search("allowed_domains", json!(["docs.rs/tokio"])),
        search("blocked_domains", json!(["https://evil.com/"])),
        search("blocked_domains", json!(["*.evil.com"])),
    ];
    let (_, told) = run(&e, &calls, &[BYPASS]).await;
    assert_eq!(told.len(), calls.len());
    for (i, t) in told.iter().enumerate() {
        let has = |u: &str| t.contains(u);
        assert!(has("docs.rs/tokio") && !has("evil.com") && has("docs.rs/serde") == (i != 3), "{i}: {t}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_page_is_read_in_its_own_encoding_and_an_empty_one_says_why() {
    let (url, _) = site(|path| match path {
        "/header" => ("text/html; charset=ISO-8859-1", b"<p>caf\xe9</p>".to_vec()),
        "/meta" => ("text/html", b"<meta charset=\"shift_jis\"><p>\x93\xfa\x96\x7b</p>".to_vec()),
        "/none" => ("text/html", b"<p>caf\xe9</p>".to_vec()),
        "/utf8" => ("text/html", "<p>caf\u{e9}</p>".into()),
        _ => ("text/html", b"<div id=root></div><script>app()</script>".to_vec()),
    });
    let e = env();
    let pages = ["header", "meta", "none", "utf8", "app"].map(|p| ("WebFetch", json!({"url": format!("{url}/{p}")})));
    let (_, told) = run(&e, &pages, &[BYPASS]).await;
    for (t, what) in told.iter().zip(["caf\u{e9}", "\u{65e5}\u{672c}", "caf\u{e9}", "caf\u{e9}", "built by JavaScript"])
    {
        assert!(t.contains(what), "{what}: {t}");
    }
}
