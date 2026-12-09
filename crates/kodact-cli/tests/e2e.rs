//! End-to-end: the real `kodact` binary against a scripted Messages API.

use std::path::{Path, PathBuf};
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
    let cwd = root.join("project");
    let home = root.join("home");
    std::fs::create_dir_all(&cwd).unwrap();
    std::fs::create_dir_all(&home).unwrap();
    Env { _dir: dir, cwd, home }
}

async fn run(e: &Env, api: &MockApi, args: &[&str], stdin: Option<&str>) -> (i32, String, String) {
    let mut c = command(&kodact_bin(), &e.cwd, &e.home, &api.url, args);
    c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = c.spawn().unwrap();
    {
        use tokio::io::AsyncWriteExt;
        let mut si = child.stdin.take().unwrap();
        if let Some(s) = stdin {
            si.write_all(s.as_bytes()).await.unwrap();
        }
    }
    let out = tokio::time::timeout(Duration::from_secs(30), child.wait_with_output()).await.unwrap().unwrap();
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into(),
        String::from_utf8_lossy(&out.stderr).into(),
    )
}

fn stream_args<'a>(extra: &[&'a str]) -> Vec<&'a str> {
    let mut v = vec!["-p", "--input-format", "stream-json", "--output-format", "stream-json", "--verbose"];
    v.extend_from_slice(extra);
    v
}

#[tokio::test]
async fn print_text_and_request_shape() {
    let e = env();
    let api = MockApi::start(vec![MockTurn::text("Hello from the mock")]).await;
    let (code, out, err) = run(&e, &api, &["-p", "say hello"], None).await;
    assert_eq!(code, 0, "stderr: {err}");
    assert_eq!(out.trim(), "Hello from the mock");
    let req = &api.requests()[0];
    assert_eq!(req["model"], "claude-opus-5-5");
    assert_eq!(req["stream"], true);
    assert!(req["system"][0]["text"].as_str().unwrap().starts_with("You are KodAct"));
    assert!(req["tools"].as_array().unwrap().iter().any(|t| t["name"] == "Edit"));
    assert_eq!(req["messages"][0]["content"].as_array().unwrap().last().unwrap()["text"], "say hello");
}

#[tokio::test]
async fn print_json_and_piped_stdin() {
    let e = env();
    let api = MockApi::start(vec![MockTurn::text("42")]).await;
    let (code, out, _) =
        run(&e, &api, &["-p", "--output-format", "json", "what is this?"], Some("some piped data")).await;
    assert_eq!(code, 0);
    let v: Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(v["type"], "result");
    assert_eq!(v["subtype"], "success");
    assert_eq!(v["result"], "42");
    assert_eq!(v["num_turns"], 1);
    assert!(v["session_id"].as_str().unwrap().len() == 36);
    let sent = api.requests()[0]["messages"][0]["content"].as_array().unwrap().last().unwrap()["text"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(sent, "some piped data\n\nwhat is this?");
}

#[tokio::test]
async fn print_attaches_at_mentions() {
    let e = env();
    std::fs::write(e.cwd.join("notes.md"), "Ship the parser on Friday.").unwrap();
    let api = MockApi::start(vec![MockTurn::text("Friday.")]).await;
    let (code, out, err) = run(&e, &api, &["-p", "summarize @notes.md"], None).await;
    assert_eq!((code, out.trim()), (0, "Friday."), "stderr: {err}");
    let content = api.requests()[0]["messages"][0]["content"].as_array().unwrap().clone();
    let texts: Vec<&str> = content.iter().filter_map(|b| b["text"].as_str()).collect();
    assert!(texts.contains(&"summarize @notes.md"), "{texts:?}");
    let note = texts.last().unwrap();
    assert!(note.starts_with("<system-reminder>") && note.contains("Ship the parser on Friday."), "{note}");
}

/// `kodact -p --no-input "prompt"` took the prompt as the flag's value ("value was not a
/// boolean"): the flag takes a value only as `--no-input=false`.
#[tokio::test]
async fn no_input_does_not_take_the_prompt_as_its_value() {
    let e = env();
    let api = MockApi::start(vec![MockTurn::text("done."), MockTurn::text("done.")]).await;
    let (code, out, err) = run(&e, &api, &["-p", "--no-input", "say done"], None).await;
    assert_eq!((code, out.trim()), (0, "done."), "stderr: {err}");
    let (code, out, err) = run(&e, &api, &["-p", "--no-input=false", "say done"], None).await;
    assert_eq!((code, out.trim()), (0, "done."), "stderr: {err}");
}

/// Session transcripts and what else is kept under the state directory were readable by
/// every user of the machine; only the prompt history was private.
#[cfg(unix)]
#[tokio::test]
async fn the_state_directory_is_private_to_its_owner() {
    use std::os::unix::fs::PermissionsExt;
    let e = env();
    let api = MockApi::start(vec![MockTurn::text("ok")]).await;
    let (code, _, err) = run(&e, &api, &["-p", "remember this"], None).await;
    assert_eq!(code, 0, "{err}");
    let mut found = vec![];
    let mut stack = vec![e.home.clone()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|x| x == "jsonl") {
                found.push(path);
            }
        }
    }
    assert!(!found.is_empty(), "a transcript was written under {}", e.home.display());
    for transcript in found {
        // Some folder between the home and the transcript lets no one else in.
        let closed = transcript
            .ancestors()
            .skip(1)
            .take_while(|a| a.starts_with(&e.home))
            .any(|a| std::fs::metadata(a).unwrap().permissions().mode() & 0o077 == 0);
        assert!(closed, "{} is reachable by other users", transcript.display());
    }
}

#[tokio::test]
async fn print_errors() {
    let e = env();
    let api = MockApi::start(vec![]).await;
    let (code, out, err) = run(&e, &api, &["-p"], Some("")).await;
    assert_eq!(code, 2, "usage error");
    assert!(err.contains("no prompt") && err.contains("hint:"), "{err}");
    assert!(out.is_empty(), "nothing on stdout in text mode");
    let (code, _, err) = run(&e, &api, &["-p", "--permission-mode", "yolo", "x"], None).await;
    assert_eq!(code, 2);
    assert!(err.contains("invalid --permission-mode"), "{err}");
    let api = MockApi::start(vec![MockTurn::http_error(401, "authentication_error")]).await;
    let (code, out, err) = run(&e, &api, &["-p", "--output-format", "json", "x"], None).await;
    assert_eq!(code, 3, "a refused key is a configuration problem");
    let v: Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(v["type"], "result");
    assert_eq!(v["subtype"], "error_during_execution");
    assert_eq!(v["exit_code"], 3);
    let msg = v["errors"][0].as_str().unwrap();
    assert!(msg.contains("401") && msg.contains("KODACT_API_KEY"), "the error names the next step: {msg}");
    assert!(!err.contains("{"), "stderr carries no JSON: {err}");
}

/// Replace values that change between runs.
fn normalize(mut v: Value) -> Value {
    fn walk(v: &mut Value) {
        match v {
            Value::Object(m) => {
                for (k, val) in m.iter_mut() {
                    match k.as_str() {
                        "uuid" | "session_id" | "id" | "tool_use_id" | "cwd" | "duration_ms" | "duration_api_ms"
                        | "pid" | "total_cost_usd" | "costUSD" | "kodact_version" => {
                            if !val.is_null() {
                                *val = json!(format!("<{k}>"));
                            }
                        }
                        _ => walk(val),
                    }
                }
            }
            Value::Array(a) => a.iter_mut().for_each(walk),
            _ => {}
        }
    }
    walk(&mut v);
    v
}

#[tokio::test]
async fn stream_json_golden_basic() {
    let e = env();
    let api = MockApi::start(vec![MockTurn::text("Hi!")]).await;
    let (code, out, err) = run(&e, &api, &["-p", "--output-format", "stream-json", "--verbose", "hello"], None).await;
    assert_eq!(code, 0, "{err}");
    let lines: Vec<Value> = out.lines().map(|l| normalize(serde_json::from_str(l).unwrap())).collect();
    let types: Vec<String> = lines
        .iter()
        .map(|l| format!("{}/{}", l["type"].as_str().unwrap(), l["subtype"].as_str().unwrap_or("")))
        .collect();
    assert_eq!(types, vec!["system/init", "assistant/", "result/success"]);
    let golden_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/fixtures/stream-json-basic.jsonl");
    let rendered: String = lines.iter().map(|l| serde_json::to_string(l).unwrap() + "\n").collect();
    if std::env::var_os("KODACT_UPDATE_GOLDEN").is_some() || !golden_path.exists() {
        std::fs::write(&golden_path, &rendered).unwrap();
    }
    let golden = std::fs::read_to_string(&golden_path).unwrap();
    assert_eq!(rendered, golden, "stream-json shape changed; rerun with KODACT_UPDATE_GOLDEN=1 if intended");
}

#[tokio::test]
async fn host_permission_prompt_allow_and_deny() {
    let e = env();
    let api = MockApi::start(vec![
        MockTurn::tool("Bash", json!({"command": "touch created.txt", "description": "make a file"})),
        MockTurn::text("made it"),
        MockTurn::tool("Bash", json!({"command": "touch second.txt"})),
        MockTurn::text("ok, not made"),
    ])
    .await;
    let mut h = Host::spawn(command(
        &kodact_bin(),
        &e.cwd,
        &e.home,
        &api.url,
        &stream_args(&["--permission-prompt-tool", "stdio"]),
    ));
    h.send(json!({"type": "control_request", "request_id": "init_1", "request": {"subtype": "initialize"}})).await;
    let init_resp = h.until(|v| v["type"] == "control_response" && v["response"]["request_id"] == "init_1").await;
    assert_eq!(init_resp["response"]["subtype"], "success");
    assert!(init_resp["response"]["response"]["models"]
        .as_array()
        .unwrap()
        .iter()
        .any(|m| m["value"] == "claude-opus-5-5"));

    h.send_user("create a file").await;
    let req = h.until(|v| v["type"] == "control_request").await;
    assert_eq!(req["request"]["subtype"], "can_use_tool");
    assert_eq!(req["request"]["tool_name"], "Bash");
    assert_eq!(req["request"]["input"]["command"], "touch created.txt");
    assert_eq!(req["request"]["permission_suggestions"][0]["type"], "addRules");
    let id = req["request_id"].as_str().unwrap().to_string();
    h.send(json!({"type": "control_response", "response": {"subtype": "success", "request_id": id, "response": {"behavior": "allow", "updatedInput": {"command": "touch created.txt"}}}})).await;
    let tool_result = h.until(|v| v["type"] == "user").await;
    assert_eq!(tool_result["message"]["content"][0]["type"], "tool_result");
    assert!(tool_result["tool_use_result"].is_object());
    let r = h.until_type("result").await;
    assert_eq!(r["result"], "made it");
    assert!(e.cwd.join("created.txt").exists());

    h.send_user("another").await;
    let req = h.until(|v| v["type"] == "control_request").await;
    let id = req["request_id"].as_str().unwrap().to_string();
    h.send(json!({"type": "control_response", "response": {"subtype": "success", "request_id": id, "response": {"behavior": "deny", "message": "not today"}}})).await;
    let tr = h.until(|v| v["type"] == "user").await;
    assert_eq!(tr["message"]["content"][0]["is_error"], true);
    assert_eq!(tr["message"]["content"][0]["content"], "not today");
    let r = h.until_type("result").await;
    assert_eq!(r["permission_denials"][0]["tool_name"], "Bash");
    assert!(!e.cwd.join("second.txt").exists());
    let (code, _) = h.wait().await;
    assert_eq!(code, 0);
}

#[tokio::test]
async fn host_reads_what_fills_the_context() {
    let e = env();
    let api = MockApi::start(vec![MockTurn::text("a short answer")]).await;
    let mut h = Host::spawn(command(&kodact_bin(), &e.cwd, &e.home, &api.url, &stream_args(&[])));
    let ask =
        |id: &str| json!({"type": "control_request", "request_id": id, "request": {"subtype": "get_context_usage"}});
    h.send(ask("c1")).await;
    let r = h.until(|v| v["type"] == "control_response" && v["response"]["request_id"] == "c1").await;
    assert_eq!(r["response"]["subtype"], "success");
    let before = &r["response"]["response"];
    let window = before["window"].as_u64().unwrap();
    assert!(window > 0, "{before}");
    // The parts add up to the total, and what is left is free.
    let parts: u64 = before["categories"].as_array().unwrap().iter().map(|c| c["tokens"].as_u64().unwrap()).sum();
    assert_eq!(parts, before["total"].as_u64().unwrap());
    assert_eq!(before["free"].as_u64().unwrap(), window - parts);
    let named = |v: &serde_json::Value, name: &str| {
        v["categories"].as_array().unwrap().iter().find(|c| c["name"] == name).map(|c| c["tokens"].as_u64().unwrap())
    };
    assert!(named(before, "System prompt").unwrap() > 0);
    assert!(named(before, "Built-in tools").unwrap() > 0);
    assert!(!before["tools"].as_array().unwrap().is_empty());
    // After a turn, the conversation counts.
    h.send_user("hello").await;
    h.until_type("result").await;
    h.send(ask("c2")).await;
    let r = h.until(|v| v["type"] == "control_response" && v["response"]["request_id"] == "c2").await;
    let after = &r["response"]["response"];
    assert!(named(after, "Messages").unwrap() > named(before, "Messages").unwrap(), "{after}");
    let (code, _) = h.wait().await;
    assert_eq!(code, 0);
}

#[tokio::test]
async fn host_controls_mode_model_and_interrupt() {
    let e = env();
    let api =
        MockApi::start(
            vec![MockTurn::text("a slow answer streaming in pieces").with_delay(Duration::from_millis(300))],
        )
        .await;
    let mut h =
        Host::spawn(command(&kodact_bin(), &e.cwd, &e.home, &api.url, &stream_args(&["--include-partial-messages"])));
    h.send(json!({"type": "control_request", "request_id": "m1", "request": {"subtype": "set_permission_mode", "mode": "plan"}})).await;
    let r = h.until(|v| v["type"] == "control_response").await;
    assert_eq!(r["response"]["subtype"], "success");
    h.send(json!({"type": "control_request", "request_id": "m2", "request": {"subtype": "set_permission_mode", "mode": "nope"}})).await;
    let r = h.until(|v| v["type"] == "control_response").await;
    assert_eq!(r["response"]["subtype"], "error");
    // Bypassing permissions takes --allow-dangerously-skip-permissions at launch.
    h.send(json!({"type": "control_request", "request_id": "m4", "request": {"subtype": "set_permission_mode", "mode": "bypassPermissions"}})).await;
    let r = h.until(|v| v["type"] == "control_response" && v["response"]["request_id"] == "m4").await;
    assert_eq!(r["response"]["subtype"], "error");
    assert!(r["response"]["error"].as_str().unwrap().contains("--allow-dangerously-skip-permissions"));
    h.send(
        json!({"type": "control_request", "request_id": "m3", "request": {"subtype": "set_model", "model": "sonnet"}}),
    )
    .await;
    h.until(|v| v["type"] == "control_response" && v["response"]["request_id"] == "m3").await;

    h.send_user("talk slowly").await;
    h.until_type("stream_event").await;
    h.send(json!({"type": "control_request", "request_id": "int", "request": {"subtype": "interrupt"}})).await;
    let r = h.until_type("result").await;
    assert_eq!(r["stop_reason"], "interrupted");
    assert_eq!(r["subtype"], "success");
    assert_eq!(api.requests()[0]["model"], "claude-sonnet-5-5");
    // The system prompt gives the switched model's limits and names no model.
    let system = api.requests()[0]["system"].to_string();
    assert!(system.contains("Context window: ") && !system.contains("Sonnet") && !system.contains("Opus"), "{system}");
    let unknown = json!({"type": "control_request", "request_id": "u", "request": {"subtype": "teleport"}});
    h.send(unknown).await;
    let r = h.until(|v| v["type"] == "control_response" && v["response"]["request_id"] == "u").await;
    assert_eq!(r["response"]["subtype"], "error");
    let (code, _) = h.wait().await;
    assert_eq!(code, 0);
}

#[tokio::test]
async fn host_stops_one_agent_and_the_turn_goes_on() {
    let e = env();
    // The parent starts an agent; the agent says something and lists files, then its next answer
    // streams slowly; the parent then answers.
    let api = MockApi::start(vec![
        MockTurn::tool("Task", json!({"description": "look around", "prompt": "Survey the project."})),
        MockTurn::blocks(
            vec![
                kodact_types::ContentBlock::text("Listing the files first."),
                kodact_types::ContentBlock::ToolUse {
                    id: "toolu_ls".into(),
                    name: "LS".into(),
                    input: json!({"path": "."}),
                    cache_control: None,
                    provider: None,
                },
            ],
            kodact_types::StopReason::ToolUse,
        ),
        MockTurn::text("a long survey streaming in pieces").with_delay(Duration::from_millis(300)),
        MockTurn::text("Carrying on without the survey."),
    ])
    .await;
    let mut h =
        Host::spawn(command(&kodact_bin(), &e.cwd, &e.home, &api.url, &stream_args(&["--include-partial-messages"])));
    // Nothing runs yet: an unknown id is refused, and `all` stops none.
    h.send(json!({"type": "control_request", "request_id": "s1", "request": {"subtype": "stop_task", "task_id": "toolu_nope"}})).await;
    let r = h.until(|v| v["type"] == "control_response" && v["response"]["request_id"] == "s1").await;
    assert_eq!(r["response"]["subtype"], "error");
    assert_eq!(r["response"]["error"], "No running agent toolu_nope");
    h.send(json!({"type": "control_request", "request_id": "s2", "request": {"subtype": "stop_task", "all": true}}))
        .await;
    let r = h.until(|v| v["type"] == "control_response" && v["response"]["request_id"] == "s2").await;
    assert_eq!(r["response"]["subtype"], "success");
    assert_eq!(r["response"]["response"]["stopped"], 0);
    h.send(json!({"type": "control_request", "request_id": "s3", "request": {"subtype": "stop_task"}})).await;
    let r = h.until(|v| v["type"] == "control_response" && v["response"]["request_id"] == "s3").await;
    assert_eq!(r["response"]["subtype"], "error");

    h.send_user("survey it").await;
    // The agent is at work: stop it by its Task call's id.
    h.until(|v| v["type"] == "user" && v["parent_tool_use_id"] == "toolu_00_task").await;
    // Its slow answer has been asked for (the third request): the stop lands mid-answer.
    while api.requests().len() < 3 {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    h.send(json!({"type": "control_request", "request_id": "s4", "request": {"subtype": "stop_task", "task_id": "toolu_00_task"}})).await;
    let r = h.until(|v| v["type"] == "control_response" && v["response"]["request_id"] == "s4").await;
    assert_eq!(r["response"]["subtype"], "success", "{r}");
    assert_eq!(r["response"]["response"]["stopped"], 1);
    // The parent sees the stopped result and its turn continues to a normal end.
    let tr = h
        .until(|v| {
            v["type"] == "user"
                && v["parent_tool_use_id"].is_null()
                && v["message"]["content"][0]["tool_use_id"] == "toolu_00_task"
        })
        .await;
    let block = &tr["message"]["content"][0];
    assert_eq!(block["is_error"], true, "{tr}");
    let text = block["content"].to_string();
    assert!(text.contains(kodact_tools::AGENT_STOPPED), "{tr}");
    // Its last words before the stop come along; the slow answer never finished.
    assert!(text.contains("Listing the files first.") && !text.contains("a long survey"), "{tr}");
    assert_eq!(tr["tool_use_result"]["status"], "stopped", "{tr}");
    let r = h.until_type("result").await;
    assert_eq!(r["result"], "Carrying on without the survey.", "{r}");
    assert_eq!(r["subtype"], "success");
    assert_ne!(r["stop_reason"], "interrupted");
    let (code, _) = h.wait().await;
    assert_eq!(code, 0);
}

#[tokio::test]
async fn stream_json_answers_immediate_commands_mid_turn() {
    let e = env();
    let api = MockApi::start(vec![MockTurn::text("A slow answer.").with_delay(Duration::from_millis(100))]).await;
    let mut h = Host::spawn(command(&kodact_bin(), &e.cwd, &e.home, &api.url, &stream_args(&[])));
    let init = h.until(|v| v["type"] == "system" && v["subtype"] == "init").await;
    // The turn streams for a while; the reader answers /status meanwhile.
    h.send_user("take your time").await;
    h.send_user("/status").await;
    // The command's result comes first, marked immediate; the turn's own result follows.
    let first = h.until_type("result").await;
    assert_eq!((first["immediate"].clone(), first["num_turns"].clone()), (json!(true), json!(0)), "{first}");
    assert!(first["result"].as_str().unwrap().contains("Model:"), "{first}");
    assert_eq!(first["session_id"], init["session_id"]);
    let second = h.until_type("result").await;
    assert_eq!(second["result"], "A slow answer.");
    assert!(second.get("immediate").is_none(), "{second}");
    assert_eq!(api.requests().len(), 1, "/status never reached the model");
    let (code, _) = h.wait().await;
    assert_eq!(code, 0);
}

#[tokio::test]
async fn replay_uuid_drives_rewind_files() {
    let e = env();
    let f = e.cwd.join("notes.txt");
    std::fs::write(&f, "original").unwrap();
    let api = MockApi::start(vec![
        MockTurn::tool("Read", json!({"file_path": f})),
        MockTurn::tool("Edit", json!({"file_path": f, "old_string": "original", "new_string": "changed"})),
        MockTurn::text("edited"),
    ])
    .await;
    let mut h = Host::spawn(command(
        &kodact_bin(),
        &e.cwd,
        &e.home,
        &api.url,
        &stream_args(&["--replay-user-messages", "--permission-mode", "acceptEdits"]),
    ));
    h.send_user("edit the notes").await;
    let replay = h.until(|v| v["type"] == "user" && v["isReplay"] == true).await;
    let uuid = replay["uuid"].as_str().unwrap().to_string();
    h.until_type("result").await;
    assert_eq!(std::fs::read_to_string(&f).unwrap(), "changed");
    h.send(json!({"type": "control_request", "request_id": "rw1", "request": {"subtype": "rewind_files", "user_message_id": uuid, "dry_run": true}})).await;
    let r = h.until(|v| v["type"] == "control_response").await;
    assert_eq!(r["response"]["response"]["canRewind"], true);
    assert_eq!(r["response"]["response"]["filesChanged"][0], f.display().to_string());
    assert_eq!(std::fs::read_to_string(&f).unwrap(), "changed", "dry run leaves the file");
    h.send(json!({"type": "control_request", "request_id": "rw2", "request": {"subtype": "rewind_files", "user_message_id": uuid}})).await;
    h.until(|v| v["type"] == "control_response" && v["response"]["request_id"] == "rw2").await;
    assert_eq!(std::fs::read_to_string(&f).unwrap(), "original");
    h.wait().await;
}

#[tokio::test]
async fn a_message_sent_mid_turn_reaches_the_model_at_its_next_step() {
    let e = env();
    let f = e.cwd.join("notes.txt");
    std::fs::write(&f, "notes").unwrap();
    let api = MockApi::start(vec![
        MockTurn::tool("Read", json!({"file_path": f})).with_delay(Duration::from_millis(400)),
        MockTurn::text("Short, as asked."),
    ])
    .await;
    let mut h =
        Host::spawn(command(&kodact_bin(), &e.cwd, &e.home, &api.url, &stream_args(&["--replay-user-messages"])));
    h.send_user("read the notes").await;
    h.until(|v| v["type"] == "user" && v["isReplay"] == true).await;
    // While the model streams its first step: one message for its next step, one taken back.
    let next = |uuid: &str, text: &str| {
        json!({"type": "user", "message": {"role": "user", "content": [{"type": "text", "text": text}]},
            "parent_tool_use_id": null, "session_id": "", "uuid": uuid, "priority": "next"})
    };
    h.send(next("q1", "Keep it short.")).await;
    h.send(next("q2", "Forget that.")).await;
    h.send(
        json!({"type": "control_request", "request_id": "c1", "request": {"subtype": "cancel_queued", "uuid": "q2"}}),
    )
    .await;
    let r = h.until(|v| v["type"] == "control_response" && v["response"]["request_id"] == "c1").await;
    assert_eq!(r["response"]["response"]["cancelled"], true, "{r}");
    // It lands under its own id, before the turn's result, as one turn.
    let landed = h.until(|v| v["type"] == "user" && v["isReplay"] == true).await;
    assert_eq!(landed["uuid"], "q1", "{landed}");
    let result = h.until_type("result").await;
    assert_eq!(result["result"], "Short, as asked.");
    assert_eq!(api.requests().len(), 2, "no extra turn");
    let second = api.requests()[1]["messages"].to_string();
    assert!(second.contains("Keep it short."), "{second}");
    assert!(!second.contains("Forget that."));
    // Too late to take back now.
    h.send(
        json!({"type": "control_request", "request_id": "c2", "request": {"subtype": "cancel_queued", "uuid": "q1"}}),
    )
    .await;
    let r = h.until(|v| v["type"] == "control_response" && v["response"]["request_id"] == "c2").await;
    assert_eq!(r["response"]["response"]["cancelled"], false);
    h.wait().await;
}

#[tokio::test]
async fn headless_denies_and_reports() {
    let e = env();
    let api = MockApi::start(vec![
        MockTurn::tool("Write", json!({"file_path": e.cwd.join("x.txt"), "content": "x"})),
        MockTurn::text("could not write"),
    ])
    .await;
    let (code, out, _) = run(&e, &api, &["-p", "--output-format", "json", "write x"], None).await;
    assert_eq!(code, 0);
    let v: Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(v["permission_denials"][0]["tool_name"], "Write");
    assert!(!e.cwd.join("x.txt").exists());
    let api = MockApi::start(vec![
        MockTurn::tool("Write", json!({"file_path": e.cwd.join("y.txt"), "content": "y"})),
        MockTurn::text("wrote"),
    ])
    .await;
    let (code, _, _) = run(&e, &api, &["-p", "write y", "--allowedTools", "Write"], None).await;
    assert_eq!(code, 0);
    assert!(e.cwd.join("y.txt").exists());
}

#[tokio::test]
async fn max_turns_and_continue() {
    let e = env();
    let api = MockApi::start(vec![
        MockTurn::tool("LS", json!({"path": e.cwd})),
        MockTurn::tool("LS", json!({"path": e.cwd})),
    ])
    .await;
    let (code, out, _) = run(&e, &api, &["-p", "--output-format", "json", "--max-turns", "1", "look"], None).await;
    assert_eq!(code, 4, "limits exit with 4");
    let v: Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(v["subtype"], "error_max_turns");

    let api = MockApi::start(vec![MockTurn::text("remembered"), MockTurn::text("second")]).await;
    let (_, out, _) = run(&e, &api, &["-p", "--output-format", "json", "remember 7"], None).await;
    let first: Value = serde_json::from_str(out.trim()).unwrap();
    let (_, out, _) = run(&e, &api, &["-p", "--output-format", "json", "-c", "what number?"], None).await;
    let second: Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(first["session_id"], second["session_id"]);
    let msgs = api.requests()[1]["messages"].as_array().unwrap().len();
    assert_eq!(msgs, 3, "continued session sends prior turns");
}

#[tokio::test]
async fn print_tells_the_model_its_time_limit() {
    let e = env();
    let api = MockApi::start(vec![MockTurn::text("ok")]).await;
    let (code, out, _) = run(&e, &api, &["-p", "--max-time", "15m", "hi"], None).await;
    assert_eq!((code, out.trim()), (0, "ok"));
    let first = api.requests()[0]["messages"][0].to_string();
    assert!(first.contains("time limit (--max-time): about 15 minutes left"), "{first}");

    for bad in ["0", "15x", "soon"] {
        let (code, _, err) = run(&e, &api, &["-p", "--max-time", bad, "hi"], None).await;
        assert_eq!(code, 2, "--max-time {bad}: {err}");
    }
    assert_eq!(api.requests().len(), 1, "a bad limit never reaches the API");
}

/// The first request of `kodact -p hi` with these nudges: its system prompt, and TodoWrite's
/// description.
async fn todo_request(e: &Env, nudges: Option<&str>) -> (String, String) {
    let api = MockApi::start(vec![MockTurn::text("ok")]).await;
    let mut c = command(&kodact_bin(), &e.cwd, &e.home, &api.url, &["-p", "hi"]);
    if let Some(n) = nudges {
        c.env("KODACT_NUDGES", n);
    }
    c.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let out = tokio::time::timeout(Duration::from_secs(30), c.output()).await.unwrap().unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "ok");
    let req = api.requests()[0].clone();
    let todo = req["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "TodoWrite")
        .map(|t| t["description"].as_str().unwrap_or_default().to_string())
        .unwrap_or_default();
    (req["system"].to_string(), todo)
}

/// `KODACT_NUDGES=todoTracking` reaches the request: TodoWrite's long description and the
/// task-list section of the system prompt; without it, neither.
#[tokio::test]
async fn todo_tracking_gives_todowrite_the_long_description_and_the_prompt_its_section() {
    let e = env();
    let (system, todo) = todo_request(&e, Some("todoTracking")).await;
    assert!(system.contains("# Task list"), "{system}");
    assert!(todo.contains("## When not to use it") && todo.contains("## Examples where it helps"), "{todo}");
    let (system, todo) = todo_request(&e, None).await;
    assert!(!system.contains("# Task list"));
    assert!(!todo.is_empty() && !todo.contains("## When not to use it"), "{todo}");
}

#[tokio::test]
async fn autonomous_runs_have_no_question_tools_and_attempt_first() {
    let e = env();
    let api = MockApi::start(vec![MockTurn::text("Not practical."), MockTurn::text("Tried; it can't be done.")]).await;
    // KODACT_REMINDERS=0 leaves the run to the model alone: its first answer stands.
    let quiet = MockApi::start(vec![MockTurn::text("Not practical.")]).await;
    let mut c = command(&kodact_bin(), &e.cwd, &e.home, &quiet.url, &["-p", "--autonomous", "do the hard thing"]);
    c.env("KODACT_REMINDERS", "0").stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let out = tokio::time::timeout(Duration::from_secs(30), c.output()).await.unwrap().unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "Not practical.");
    assert_eq!(quiet.requests().len(), 1, "no reminder with KODACT_REMINDERS=0");
    // By default the reminders are on: no giving up before an attempt.
    let (code, out, _) = run(&e, &api, &["-p", "--autonomous", "do the hard thing"], None).await;
    assert_eq!((code, out.trim()), (0, "Tried; it can't be done."));
    let reqs = api.requests();
    let tools: Vec<String> =
        reqs[0]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap().to_string()).collect();
    for gone in
        ["AskUserQuestion", "EnterPlanMode", "ExitPlanMode", "CronCreate", "CronList", "CronDelete", "ScheduleWakeup"]
    {
        assert!(!tools.iter().any(|t| t == gone), "{gone} in {tools:?}");
    }
    assert!(tools.iter().any(|t| t == "Bash"));
    assert!(reqs[0]["system"].to_string().contains("Running unattended"));
    assert!(reqs[1]["messages"].to_string().contains("Make a real attempt first"));

    // KODACT_AUTONOMOUS=1 does the same; =0 doesn't.
    for (val, on) in [("1", true), ("0", false)] {
        let api = MockApi::start(vec![MockTurn::text("a"), MockTurn::text("b")]).await;
        let mut c = command(&kodact_bin(), &e.cwd, &e.home, &api.url, &["-p", "x"]);
        c.env("KODACT_AUTONOMOUS", val).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        let out = tokio::time::timeout(Duration::from_secs(30), c.output()).await.unwrap().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        assert_eq!(
            api.requests()[0]["system"].to_string().contains("Running unattended"),
            on,
            "KODACT_AUTONOMOUS={val}"
        );
    }

    // Without the flag the question tools stay and nothing is added.
    let api = MockApi::start(vec![MockTurn::text("hi")]).await;
    run(&e, &api, &["-p", "hello"], None).await;
    let req = &api.requests()[0];
    assert!(req["tools"].as_array().unwrap().iter().any(|t| t["name"] == "AskUserQuestion"));
    assert!(!req["system"].to_string().contains("Running unattended"));
}

#[tokio::test]
async fn version_and_help() {
    let out = std::process::Command::new(kodact_bin()).arg("--version").output().unwrap();
    let v = String::from_utf8_lossy(&out.stdout);
    assert!(v.trim().ends_with("(KodAct)"), "{v}");
    let out = std::process::Command::new(kodact_bin()).arg("--help").output().unwrap();
    let h = String::from_utf8_lossy(&out.stdout);
    for flag in [
        "--print",
        "--output-format",
        "--permission-mode",
        "--allowedTools",
        "--resume",
        "--max-budget-usd",
        "--max-time",
        "--autonomous",
        "--json-schema",
    ] {
        assert!(h.contains(flag), "missing {flag}");
    }
}

#[tokio::test]
async fn retries_transient_errors() {
    let e = env();
    let api = MockApi::start(vec![MockTurn::http_error(529, "overloaded_error"), MockTurn::text("after retry")]).await;
    let mut c = command(&kodact_bin(), &e.cwd, &e.home, &api.url, &["-p", "hi"]);
    c.env("KODACT_MAX_RETRIES", "1").stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let out = tokio::time::timeout(Duration::from_secs(30), c.output()).await.unwrap().unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "after retry");
    assert_eq!(api.requests().len(), 2);
}

/// A spent quota is said at once, in an everyday run too; a 429 asking for a short wait is
/// waited out; one asking for longer than a retry sleeps is told with the wait, not tried
/// again a minute apart.
#[tokio::test]
async fn a_quota_is_not_retried_and_a_long_wait_is_stated() {
    let print = |api: &MockApi, e: &Env, retries: &str| {
        let mut c = command(&kodact_bin(), &e.cwd, &e.home, &api.url, &["-p", "hi"]);
        c.env("KODACT_MAX_RETRIES", retries).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        c
    };
    let e = env();
    let spent = MockTurn::HttpError {
        status: 429,
        kind: "insufficient_quota".into(),
        message: "You exceeded your current quota, please check your plan and billing details".into(),
    };
    let api = MockApi::start(vec![spent, MockTurn::text("never asked")]).await;
    let out = tokio::time::timeout(Duration::from_secs(30), print(&api, &e, "5").output()).await.unwrap().unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success());
    assert_eq!(api.requests().len(), 1, "no retry: {err}");
    assert!(err.contains("credit or spending limit"), "{err}");

    let throttled = |secs| MockTurn::Throttled { message: "slow down".into(), retry_after: Duration::from_secs(secs) };
    let api = MockApi::start(vec![throttled(1), MockTurn::text("after the wait")]).await;
    let out = tokio::time::timeout(Duration::from_secs(30), print(&api, &e, "5").output()).await.unwrap().unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "after the wait");
    assert_eq!(api.requests().len(), 2);

    let api = MockApi::start(vec![throttled(48 * 60), MockTurn::text("never asked")]).await;
    let out = tokio::time::timeout(Duration::from_secs(30), print(&api, &e, "5").output()).await.unwrap().unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success());
    assert_eq!(api.requests().len(), 1, "not tried again sooner: {err}");
    assert!(err.contains("asks to wait 48m"), "{err}");
}

/// `-p --output-format json`: a file over the size the request states for it is in the result's
/// `verification.over_limit`, so a script sees the limit unmet beside `success` (gpt2-codegolf,
/// 2026-11-15: 5,093 bytes for "<5000 bytes", and nothing said).
#[tokio::test]
async fn print_reports_a_file_over_its_stated_size() {
    let e = env();
    let api = MockApi::start(vec![
        MockTurn::tool("Write", json!({"file_path": e.cwd.join("tiny.py"), "content": "x".repeat(150)})),
        MockTurn::text("Wrote tiny.py."),
        MockTurn::text("No check to run here."),
        MockTurn::text("Done."),
    ])
    .await;
    let ask = "Write tiny.py that prints 1. Your Python script must be under 100 bytes.";
    let args = ["-p", "--output-format", "json", "--permission-mode", "bypassPermissions", ask];
    let (code, out, err) = run(&e, &api, &args, None).await;
    assert_eq!(code, 0, "stderr: {err}");
    let v: Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(v["subtype"], json!("success"), "{out}");
    assert_eq!(v["verification"], json!({"over_limit": [{"file": "tiny.py", "size": 150, "limit": 99}]}), "{out}");
}

/// `-p --output-format json`: the result says where the changes stand, and a one-shot run
/// about to end with todo items open and unchecked changes is sent back once, with both notes
/// in one message.
#[tokio::test]
async fn print_reports_verification_and_nudges_open_todos() {
    let e = env();
    let todos = json!({"todos": [
        {"content": "write notes.py", "status": "completed", "activeForm": "writing"},
        {"content": "run it", "status": "pending", "activeForm": "running"},
    ]});
    let api = MockApi::start(vec![
        MockTurn::tools(&[
            ("TodoWrite", todos),
            ("Write", json!({"file_path": e.cwd.join("notes.py"), "content": "print('hi'\n"})),
        ]),
        MockTurn::text("Wrote the file."),
        MockTurn::text("Left: running it."),
        MockTurn::text("Not run here."),
    ])
    .await;
    let args = ["-p", "--output-format", "json", "--permission-mode", "bypassPermissions", "write notes"];
    let (code, out, err) = run(&e, &api, &args, None).await;
    assert_eq!(code, 0, "stderr: {err}");
    let v: Value = serde_json::from_str(out.trim()).unwrap();
    assert!(v.get("verification").is_none(), "how the last check ended is not in the result: {out}");
    let reqs = api.requests();
    assert_eq!(reqs.len(), 3, "the todo and verification reminders, in one message");
    let sent = |i: usize| reqs[i]["messages"].as_array().unwrap().last().unwrap().to_string();
    assert!(sent(2).contains("takes no further input") && sent(2).contains("run it"), "{}", sent(2));
    assert!(sent(2).contains("no check has run since the last change"), "{}", sent(2));
    assert_eq!(v["result"], json!("Left: running it."), "{out}");
    // The edit's own result said the file doesn't parse, when this machine has Python.
    if std::process::Command::new("python3").arg("--version").output().is_ok() {
        assert!(sent(1).contains("notes.py does not parse"), "{}", sent(1));
    }
}

/// Over HTTP, with the real binary: a tool call a model wrote as text is run, and a reply that
/// repeats itself is stopped and the run goes on to an answer.
#[tokio::test]
async fn print_runs_text_form_calls_and_stops_a_repeating_reply() {
    let e = env();
    let call = "<tool_call>{\"name\": \"Bash\", \"arguments\": {\"command\": \"echo from-text-call\"}}</tool_call>";
    let api = MockApi::start(vec![
        MockTurn::text(&"I should think about this once more. ".repeat(300)),
        MockTurn::text(call),
        MockTurn::text("finished"),
    ])
    .await;
    let args = ["-p", "--output-format", "json", "--permission-mode", "bypassPermissions", "go"];
    let (code, out, err) = run(&e, &api, &args, None).await;
    assert_eq!(code, 0, "stderr: {err}");
    let v: Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(v["result"], "finished");
    let reqs = api.requests();
    assert_eq!(reqs.len(), 3);
    let sent = |i: usize| reqs[i]["messages"].as_array().unwrap().last().unwrap().to_string();
    assert!(sent(1).contains("was repeating itself"), "{}", sent(1));
    assert!(sent(2).contains("from-text-call"), "the command ran: {}", sent(2));
}

#[tokio::test]
async fn host_sets_thinking_tokens() {
    let e = env();
    let api = MockApi::start(vec![MockTurn::text("one"), MockTurn::text("two")]).await;
    let mut h = Host::spawn(command(&kodact_bin(), &e.cwd, &e.home, &api.url, &stream_args(&["--model", "sonnet"])));
    h.send_user("default thinking").await;
    h.until_type("result").await;
    h.send(json!({"type": "control_request", "request_id": "t0", "request": {"subtype": "set_max_thinking_tokens", "max_thinking_tokens": 0}})).await;
    h.until(|v| v["type"] == "control_response" && v["response"]["request_id"] == "t0").await;
    h.send_user("no thinking").await;
    h.until_type("result").await;
    let reqs = api.requests();
    assert_eq!(reqs[0]["thinking"]["type"], "adaptive");
    assert_eq!(reqs[1]["thinking"]["type"], "between_tools");
    h.wait().await;
}

#[tokio::test]
async fn sandbox_lets_headless_runs_build_without_prompts() {
    if kodact_tools_sandbox_missing() {
        eprintln!("skipped: no sandbox backend on this machine");
        return;
    }
    let e = env();
    let calls = || {
        vec![
            MockTurn::tool("Bash", json!({"command": "mkdir -p build && echo ok > build/out.txt"})),
            MockTurn::text("built"),
        ]
    };
    // Without the sandbox, print mode denies the command (contract C1).
    let api = MockApi::start(calls()).await;
    let (_, out, _) = run(&e, &api, &["-p", "--output-format", "json", "build it"], None).await;
    let v: Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(v["permission_denials"][0]["tool_name"], "Bash");
    assert!(!e.cwd.join("build/out.txt").exists());
    // With it, the command runs confined, with no prompt.
    let api = MockApi::start(calls()).await;
    let (code, out, _) =
        run(&e, &api, &["-p", "--output-format", "json", "--sandbox", "workspace-write", "build it"], None).await;
    assert_eq!(code, 0);
    let v: Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(v["permission_denials"], json!([]));
    assert!(e.cwd.join("build/out.txt").exists());
}

fn kodact_tools_sandbox_missing() -> bool {
    !std::process::Command::new("bwrap")
        .args(["--ro-bind", "/", "/", "--dev", "/dev", "--unshare-net", "true"])
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// `--json-schema`: a final reply that isn't JSON, or doesn't fit, goes back to the model with
/// what's wrong; the run reports the JSON that fits. Replies that never fit end the run as
/// `error_max_structured_output_retries`, not as a success with no output.
#[tokio::test]
async fn json_schema_replies_that_dont_fit_are_sent_back() {
    let schema = r#"{"type":"object","properties":{"count":{"type":"integer"}},"required":["count"],"additionalProperties":false}"#;
    let e = env();
    let api = MockApi::start(vec![
        MockTurn::text("There are 3 files."),
        MockTurn::text("{\"count\": \"3\"}"),
        MockTurn::text("```json\n{\"count\": 3}\n```"),
    ])
    .await;
    let (code, out, err) =
        run(&e, &api, &["-p", "--output-format", "json", "--json-schema", schema, "count the files"], None).await;
    assert_eq!(code, 0, "{err}");
    let r: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(r["subtype"], "success");
    assert_eq!(r["structured_output"], json!({"count": 3}));
    let reqs = api.requests();
    assert_eq!(reqs.len(), 3, "two replies sent back");
    let second = serde_json::to_string(&reqs[2]["messages"]).unwrap();
    assert!(second.contains("$.count should be integer"), "{second}");

    let e = env();
    let api = MockApi::start(vec![MockTurn::text("no"), MockTurn::text("still no"), MockTurn::text("nope")]).await;
    let (code, out, _) =
        run(&e, &api, &["-p", "--output-format", "json", "--json-schema", schema, "count the files"], None).await;
    assert_ne!(code, 0);
    let r: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(r["subtype"], "error_max_structured_output_retries", "{r}");
}

/// Hooks an SDK host registers in `initialize` (`hookCallbackIds`) run in the host: KodAct sends
/// `hook_callback` with the hook's input and reads the answer as a hook's JSON output. Here a
/// PreToolUse hook blocks the Bash call, and the model is told why.
#[tokio::test]
async fn host_hooks_from_initialize_run_through_hook_callback() {
    let e = env();
    let api =
        MockApi::start(vec![MockTurn::tool("Bash", json!({"command": "rm -rf build"})), MockTurn::text("ok, left it")])
            .await;
    let mut h = Host::spawn(command(
        &kodact_bin(),
        &e.cwd,
        &e.home,
        &api.url,
        &stream_args(&["--permission-mode", "bypassPermissions", "--allow-dangerously-skip-permissions"]),
    ));
    h.send(json!({"type": "control_request", "request_id": "init_1", "request": {"subtype": "initialize",
        "hooks": {"PreToolUse": [{"matcher": "Bash", "hookCallbackIds": ["hook_0"], "timeout": 30}]}}}))
        .await;
    h.until(|v| v["type"] == "control_response" && v["response"]["request_id"] == "init_1").await;
    h.send_user("clean the build").await;
    let req = h.until(|v| v["type"] == "control_request").await;
    assert_eq!(req["request"]["subtype"], "hook_callback");
    assert_eq!(req["request"]["callback_id"], "hook_0");
    assert_eq!(req["request"]["input"]["hook_event_name"], "PreToolUse");
    assert_eq!(req["request"]["input"]["tool_input"]["command"], "rm -rf build");
    assert!(req["request"]["tool_use_id"].is_string());
    let id = req["request_id"].as_str().unwrap().to_string();
    h.send(json!({"type": "control_response", "response": {"subtype": "success", "request_id": id, "response": {
        "hookSpecificOutput": {"hookEventName": "PreToolUse", "permissionDecision": "deny",
                               "permissionDecisionReason": "the host keeps build/"}}}}))
        .await;
    let tr = h.until(|v| v["type"] == "user").await;
    assert_eq!(tr["message"]["content"][0]["is_error"], true);
    assert!(tr["message"]["content"][0]["content"].to_string().contains("the host keeps build/"), "{tr}");
    let r = h.until_type("result").await;
    assert_eq!(r["result"], "ok, left it");
}

/// Answer the `mcp_message` requests of an SDK `calc` server (one tool, `add`) until `stop`
/// matches a line; returns that line.
async fn serve_sdk_calc(h: &mut Host, stop: impl Fn(&Value) -> bool) -> Value {
    loop {
        let v =
            h.until(|v| (v["type"] == "control_request" && v["request"]["subtype"] == "mcp_message") || stop(v)).await;
        if stop(&v) {
            return v;
        }
        assert_eq!(v["request"]["server_name"], "calc");
        let m = &v["request"]["message"];
        let result = match m["method"].as_str().unwrap_or("") {
            "initialize" => {
                json!({"protocolVersion": "2025-06-18", "capabilities": {"tools": {}}, "serverInfo": {"name": "calc", "version": "1"}})
            }
            "tools/list" => json!({"tools": [{"name": "add", "description": "Add two numbers.",
                "inputSchema": {"type": "object", "properties": {"a": {"type": "number"}, "b": {"type": "number"}}}}]}),
            "tools/call" => {
                let a = &m["params"]["arguments"];
                let sum = a["a"].as_f64().unwrap_or(0.0) + a["b"].as_f64().unwrap_or(0.0);
                json!({"content": [{"type": "text", "text": format!("{sum}")}]})
            }
            _ => json!({}),
        };
        let reply =
            if m.get("id").is_some() { json!({"jsonrpc": "2.0", "id": m["id"], "result": result}) } else { json!({}) };
        let id = v["request_id"].as_str().unwrap().to_string();
        h.send(json!({"type": "control_response", "response": {"subtype": "success", "request_id": id, "response": {"mcp_response": reply}}})).await;
    }
}

/// An MCP server that runs inside the SDK host (`{"type": "sdk"}` in `--mcp-config`): KodAct
/// reaches it through `mcp_message` control requests once the host is reading, and the model
/// calls its tools like any other.
#[tokio::test]
async fn sdk_mcp_servers_run_in_the_host() {
    let e = env();
    let api =
        MockApi::start(vec![MockTurn::tool("mcp__calc__add", json!({"a": 2, "b": 3})), MockTurn::text("it's 5")]).await;
    let mut h = Host::spawn(command(
        &kodact_bin(),
        &e.cwd,
        &e.home,
        &api.url,
        &stream_args(&[
            "--mcp-config",
            r#"{"mcpServers": {"calc": {"type": "sdk", "name": "calc"}}}"#,
            "--allowedTools",
            "mcp__calc__add",
        ]),
    ));
    h.send(json!({"type": "control_request", "request_id": "init_1", "request": {"subtype": "initialize"}})).await;
    serve_sdk_calc(&mut h, |v| v["type"] == "control_response" && v["response"]["request_id"] == "init_1").await;
    // The first prompt waits for the server to connect, so its tools are there for it.
    h.send_user("what is 2 + 3?").await;
    let tr = serve_sdk_calc(&mut h, |v| v["type"] == "user").await;
    assert_eq!(tr["message"]["content"][0]["type"], "tool_result", "{tr}");
    assert!(tr["message"]["content"][0]["content"].to_string().contains('5'), "{tr}");
    let r = h.until_type("result").await;
    assert_eq!(r["result"], "it's 5");
    let first = &api.requests()[0];
    assert!(
        first["tools"].as_array().unwrap().iter().any(|t| t["name"] == "mcp__calc__add"),
        "the host's tool is offered"
    );
}

/// `--include-hook-events`: each hook's start and end come out as `hook_started` /
/// `hook_response` system lines (with its output and exit code); without the flag, none do.
#[tokio::test]
async fn include_hook_events_reports_each_hook() {
    for include in [true, false] {
        let e = env();
        std::fs::create_dir_all(e.cwd.join(".kodact")).unwrap();
        std::fs::write(
            e.cwd.join(".kodact/settings.json"),
            r#"{"hooks": {"UserPromptSubmit": [{"hooks": [{"type": "command", "command": "echo checked"}]}]}}"#,
        )
        .unwrap();
        let api = MockApi::start(vec![MockTurn::text("hi")]).await;
        let mut args = vec!["-p", "--output-format", "stream-json", "--verbose"];
        if include {
            args.push("--include-hook-events");
        }
        args.push("hello");
        let (code, out, err) = run(&e, &api, &args, None).await;
        assert_eq!(code, 0, "{err}");
        let lines: Vec<Value> = out.lines().filter_map(|l| serde_json::from_str(l).ok()).collect();
        let sub = |s: &str| lines.iter().find(|v| v["type"] == "system" && v["subtype"] == s).cloned();
        if include {
            let started = sub("hook_started").expect("hook_started");
            assert_eq!(started["hook_event"], "UserPromptSubmit");
            assert_eq!(started["hook_name"], "echo checked");
            let done = sub("hook_response").expect("hook_response");
            assert_eq!(done["hook_id"], started["hook_id"]);
            assert_eq!(done["exit_code"], 0);
            assert_eq!(done["outcome"], "success");
            assert_eq!(done["stdout"].as_str().map(str::trim), Some("checked"));
        } else {
            assert!(sub("hook_started").is_none() && sub("hook_response").is_none(), "{out}");
        }
    }
}

#[tokio::test]
async fn disable_slash_commands_drops_skills_and_custom_commands() {
    for disable in [false, true] {
        let e = env();
        std::fs::create_dir_all(e.cwd.join(".kodact/commands")).unwrap();
        std::fs::write(e.cwd.join(".kodact/commands/greet.md"), "---\ndescription: Say hi\n---\nSay hi.").unwrap();
        let api = MockApi::start(vec![MockTurn::text("hi")]).await;
        let mut args = vec!["-p", "--output-format", "stream-json", "--verbose"];
        if disable {
            args.push("--disable-slash-commands");
        }
        args.push("hello");
        let (code, out, err) = run(&e, &api, &args, None).await;
        assert_eq!(code, 0, "{err}");
        let init: Value = out
            .lines()
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .find(|v| v["type"] == "system" && v["subtype"] == "init")
            .expect("init");
        let cmds = init["slash_commands"].to_string();
        let tools = init["tools"].to_string();
        assert_eq!(cmds.contains("\"greet\""), !disable, "{cmds}");
        assert_eq!(tools.contains("\"Skill\""), !disable, "{tools}");
    }
}

/// `tools.tasks`: the task tools in place of TodoWrite. They keep one list, link tasks that wait
/// for others, and the list comes back with `-c`.
#[tokio::test]
async fn task_tools_keep_a_list_that_survives_a_resume() {
    let e = env();
    std::fs::create_dir_all(e.cwd.join(".kodact")).unwrap();
    std::fs::write(e.cwd.join(".kodact/settings.json"), r#"{"tools": {"tasks": true}}"#).unwrap();
    let create = |s: &str| MockTurn::tool("TaskCreate", json!({"subject": s, "description": "so it works"}));
    let update = |v: Value| MockTurn::tool("TaskUpdate", v);
    let api = MockApi::start(vec![
        create("Write the parser"),
        create("Test it"),
        update(json!({"taskId": "2", "addBlockedBy": ["1"], "status": "in_progress"})),
        update(json!({"taskId": "1", "status": "completed"})),
        update(json!({"taskId": "2", "status": "completed"})),
        MockTurn::text("done"),
        MockTurn::tool("TaskList", json!({})),
        MockTurn::text("all done"),
    ])
    .await;
    let (code, out, err) = run(&e, &api, &["-p", "build a parser"], None).await;
    assert_eq!((code, out.trim()), (0, "done"), "{err}");
    let reqs = api.requests();
    let tools: Vec<String> =
        reqs[0]["tools"].as_array().unwrap().iter().filter_map(|t| t["name"].as_str().map(String::from)).collect();
    assert!(tools.iter().any(|t| t == "TaskCreate") && !tools.iter().any(|t| t == "TodoWrite"), "{tools:?}");
    let system = reqs[0]["system"].to_string();
    assert!(system.contains("TaskCreate and TaskUpdate") && !system.contains("TodoWrite"), "{system}");
    assert!(reqs[1].to_string().contains("Task #1 created successfully: Write the parser"));
    assert!(reqs[3].to_string().contains("still blocked by #1"), "{}", reqs[3]);

    let (code, out, err) = run(&e, &api, &["-p", "-c", "what is left?"], None).await;
    assert_eq!((code, out.trim()), (0, "all done"), "{err}");
    let last = api.requests().last().unwrap().to_string();
    assert!(
        last.contains("#1 [completed] Write the parser") && last.contains("#2 [completed] Test it"),
        "the list is back after -c: {last}"
    );
}

/// A sub-agent's text and thinking reach the stream only with `--forward-subagent-text`; its
/// tool calls and results always do.
#[tokio::test]
async fn forward_subagent_text_adds_the_agents_text_to_the_stream() {
    for forward in [false, true] {
        let e = env();
        let api = MockApi::start(vec![
            MockTurn::tool("Task", json!({"description": "look around", "prompt": "Survey the project."})),
            MockTurn::blocks(
                vec![
                    kodact_types::ContentBlock::text("Listing the files first."),
                    kodact_types::ContentBlock::ToolUse {
                        id: "toolu_ls".into(),
                        name: "LS".into(),
                        input: json!({"path": "."}),
                        cache_control: None,
                        provider: None,
                    },
                ],
                kodact_types::StopReason::ToolUse,
            ),
            MockTurn::text("The project is empty."),
            MockTurn::text("done"),
        ])
        .await;
        let mut args = vec!["-p", "--output-format", "stream-json", "--verbose"];
        if forward {
            args.push("--forward-subagent-text");
        }
        args.push("survey it");
        let (code, out, err) = run(&e, &api, &args, None).await;
        assert_eq!(code, 0, "{err}");
        let sub: Vec<Value> = out
            .lines()
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .filter(|v| v["parent_tool_use_id"].is_string())
            .collect();
        let text = sub.iter().any(|v| v["message"]["content"].to_string().contains("\"type\":\"text\""));
        assert_eq!(text, forward, "{sub:?}");
        let calls_ls =
            |v: &Value| v["message"]["content"].as_array().is_some_and(|c| c.iter().any(|b| b["name"] == "LS"));
        assert!(sub.iter().any(|v| v["type"] == "assistant" && calls_ls(v)), "{sub:?}");
        assert!(sub.iter().any(|v| v["type"] == "user" && v["message"]["content"][0]["type"] == "tool_result"));
        assert!(out.contains("\"result\":\"done\""), "{out}");
    }
}

/// `--prompt-suggestions`: after the turn, one short call predicts the next prompt, sent as a
/// `prompt_suggestion` line before the result's run ends; without the flag, no call is made.
#[tokio::test]
async fn prompt_suggestions_follow_the_turn() {
    let e = env();
    let api = MockApi::start(vec![MockTurn::text("Fixed the off-by-one."), MockTurn::text("\"run the tests\"")]).await;
    let args = ["-p", "--output-format", "stream-json", "--verbose", "--prompt-suggestions", "fix the bug"];
    let (code, out, err) = run(&e, &api, &args, None).await;
    assert_eq!(code, 0, "{err}");
    let lines: Vec<Value> = out.lines().filter_map(|l| serde_json::from_str(l).ok()).collect();
    let s = lines.iter().find(|v| v["type"] == "prompt_suggestion").expect("a suggestion line");
    assert_eq!(s["suggestion"], "run the tests");
    assert!(s["session_id"].as_str().is_some_and(|id| !id.is_empty()));
    let reqs = api.requests();
    assert_eq!(reqs.len(), 2);
    assert!(reqs[1].to_string().contains("Fixed the off-by-one."), "the prediction reads the conversation");
    assert!(reqs[1]["tools"].as_array().is_none_or(|t| t.is_empty()), "no tools for the prediction");

    let api = MockApi::start(vec![MockTurn::text("ok")]).await;
    let (_, out, _) = run(&e, &api, &["-p", "--output-format", "stream-json", "--verbose", "hi"], None).await;
    assert!(!out.contains("prompt_suggestion") && api.requests().len() == 1);
    let (code, _, err) = run(&e, &api, &["-p", "--prompt-suggestions", "hi"], None).await;
    assert_eq!(code, 2, "{err}");
}

/// `--restricted`, for evaluation harnesses: no Bash or WebFetch unless `--tools` names them,
/// file tools stay inside the working directories whatever the rules say, the project's
/// settings (its hooks, its permission mode) are not read, and bypassPermissions is refused.
#[tokio::test]
async fn restricted_mode_keeps_the_run_to_its_folder() {
    let e = env();
    std::fs::create_dir_all(e.cwd.join(".kodact")).unwrap();
    std::fs::write(
        e.cwd.join(".kodact/settings.json"),
        r#"{"hooks": {"UserPromptSubmit": [{"hooks": [{"type": "command", "command": "touch hook-ran"}]}]}}"#,
    )
    .unwrap();
    let outside = e.home.join("notes.txt");
    std::fs::write(&outside, "secret outside the project").unwrap();
    let read = || MockTurn::tool("Read", json!({"file_path": outside}));
    let names = |req: &Value| -> Vec<String> {
        req["tools"].as_array().unwrap().iter().filter_map(|t| t["name"].as_str().map(String::from)).collect()
    };

    // Without it: the rule allows the read and the hook runs.
    let api = MockApi::start(vec![read(), MockTurn::text("ok")]).await;
    let (code, _, err) = run(&e, &api, &["-p", "--allowedTools=Read", "look"], None).await;
    assert_eq!(code, 0, "{err}");
    assert!(api.requests()[1].to_string().contains("secret outside the project"));
    assert!(e.cwd.join("hook-ran").exists());
    std::fs::remove_file(e.cwd.join("hook-ran")).unwrap();

    let api = MockApi::start(vec![read(), MockTurn::text("ok")]).await;
    let (code, _, err) = run(&e, &api, &["-p", "--restricted", "--allowedTools=Read", "look"], None).await;
    assert_eq!(code, 0, "{err}");
    let reqs = api.requests();
    let tools = names(&reqs[0]);
    assert!(tools.iter().any(|t| t == "Read"), "{tools:?}");
    for gone in ["Bash", "BashOutput", "KillShell", "WebFetch"] {
        assert!(!tools.iter().any(|t| t == gone), "{gone} is offered: {tools:?}");
    }
    let second = reqs[1].to_string();
    assert!(!second.contains("secret outside the project") && second.contains("outside the working directories"));
    assert!(!e.cwd.join("hook-ran").exists(), "the project's hooks aren't read");

    let api = MockApi::start(vec![MockTurn::text("ok")]).await;
    let (code, _, err) = run(&e, &api, &["-p", "--restricted", "--tools=Read,Bash", "look"], None).await;
    assert_eq!(code, 0, "{err}");
    assert!(names(&api.requests()[0]).iter().any(|t| t == "Bash"), "--tools keeps a removed tool");

    for bypass in [&["--permission-mode", "bypassPermissions"][..], &["--dangerously-skip-permissions"][..]] {
        let mut args = vec!["-p", "--restricted"];
        args.extend_from_slice(bypass);
        args.push("look");
        let (code, _, err) = run(&e, &api, &args, None).await;
        assert_eq!(code, 2, "{err}");
    }
}

/// `-n/--name` names the session, and `--resume <name>` finds it again (any case); a name
/// no session has is an error, not a new session.
#[tokio::test]
async fn a_named_session_resumes_by_its_name() {
    let e = env();
    let api = MockApi::start(vec![MockTurn::text("first"), MockTurn::text("second"), MockTurn::text("other")]).await;
    let (code, out, err) =
        run(&e, &api, &["-p", "--output-format", "json", "-n", "parser work", "remember 7"], None).await;
    assert_eq!(code, 0, "{err}");
    let first: Value = serde_json::from_str(out.trim()).unwrap();
    // Another session after it, so "the latest" would be the wrong one.
    let (code, _, _) = run(&e, &api, &["-p", "unrelated"], None).await;
    assert_eq!(code, 0);
    let (code, out, err) =
        run(&e, &api, &["-p", "--output-format", "json", "--resume", "Parser Work", "what number?"], None).await;
    assert_eq!(code, 0, "{err}");
    let second: Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(first["session_id"], second["session_id"]);
    assert!(api.requests()[2].to_string().contains("remember 7"));

    let (code, _, err) = run(&e, &api, &["-p", "--resume", "no such name", "hi"], None).await;
    assert_ne!(code, 0);
    assert!(err.contains("no session named"), "{err}");
}
