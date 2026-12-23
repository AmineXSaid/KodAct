//! What isn't an ordinary file, reply or place: a pipe to read, a server's own way of streaming,
//! a full disk, a temporary folder that isn't there.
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

#[tokio::test(flavor = "multi_thread")]
async fn a_pipe_or_a_device_is_refused_instead_of_read_for_ever() {
    let e = env();
    assert!(std::process::Command::new("mkfifo").arg(e.cwd.join("pipe")).status().unwrap().success());
    let api = MockApi::start(vec![
        MockTurn::tools(&[
            ("Read", json!({"file_path": "pipe"})),
            // Never ends, and never fills the memory: a test that fails here must not.
            ("Read", json!({"file_path": "/dev/tty"})),
        ]),
        MockTurn::text("done"),
    ])
    .await;
    let (code, out, err) = end(start(&e, &api, &["-p", "see @pipe", "--dangerously-skip-permissions"])).await;
    assert_eq!((code, out.trim()), (0, "done"), "{err}");
    let told = told(&api);
    assert!(told[0].contains("is a pipe, not a file") && told[1].contains("is a device, not a file"), "{told:?}");
    assert!(api.requests()[0]["messages"].to_string().contains("pipe was not attached: a pipe"), "the mention too");
}

/// An OpenAI-compatible server that sends `replies`, one per request, as written.
fn server(replies: Vec<Vec<&'static str>>) -> String {
    use std::io::{BufRead, BufReader, Read, Write};
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/v1", l.local_addr().unwrap());
    std::thread::spawn(move || {
        let mut replies = replies.into_iter();
        for s in l.incoming() {
            let mut s = s.unwrap();
            let mut r = BufReader::new(s.try_clone().unwrap());
            let (mut first, mut len) = (String::new(), 0);
            r.read_line(&mut first).unwrap();
            loop {
                let mut h = String::new();
                if r.read_line(&mut h).unwrap_or(0) < 3 {
                    break;
                }
                if let Some(n) = h.to_ascii_lowercase().strip_prefix("content-length:") {
                    len = n.trim().parse().unwrap();
                }
            }
            let mut body = vec![0; len];
            r.read_exact(&mut body).unwrap();
            // The question about the model's limits is not one of the replies.
            let probe = String::from_utf8_lossy(&body).contains("\"max_tokens\":100000000");
            let (status, kind, text) = if first.starts_with("POST") && !probe {
                let chunks = replies.next().unwrap_or_default();
                let text: String = chunks.iter().map(|c| format!("data: {c}\n\n")).collect();
                ("200 OK", "text/event-stream", text + "data: [DONE]\n\n")
            } else {
                ("400 Bad Request", "application/json", r#"{"error":{"message":"no"}}"#.to_string())
            };
            let head = format!(
                "HTTP/1.1 {status}\r\ncontent-type: {kind}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                text.len()
            );
            let _ = s.write_all((head + &text).as_bytes());
        }
    });
    url
}

#[tokio::test(flavor = "multi_thread")]
async fn replies_streamed_in_a_server_s_own_way_are_read() {
    let e = env();
    let none = MockApi::start(vec![]).await;
    let url = server(vec![
        // Two calls whose arguments come in turns.
        vec![
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"a","function":{"name":"Bash","arguments":"{\"comm"}}]}}]}"#,
            r#"{"choices":[{"delta":{"tool_calls":[{"index":1,"id":"b","function":{"name":"Bash","arguments":"{\"command\""}}]}}]}"#,
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"and\": \"touch A\"}"}}]}}]}"#,
            r#"{"choices":[{"delta":{"tool_calls":[{"index":1,"function":{"arguments":": \"touch B\"}"}}]}}]}"#,
            r#"{"choices":[{"delta":{},"finish_reason":"tool_calls"}]}"#,
        ],
        // Reasoning in the text, a tag cut in two, a character cut in two, and text in parts.
        vec![
            r#"{"choices":[{"delta":{"content":"<thi"}}]}"#,
            r#"{"choices":[{"delta":{"content":"nk>secret plan</th"}}]}"#,
            r#"{"choices":[{"delta":{"content":"ink>\n\nAll done \ud83d"}}]}"#,
            r#"{"choices":[{"delta":{"content":"\ude00 with <think> tags"}}]}"#,
            r#"{"choices":[{"delta":{"content":[{"type":"text","text":" and parts"}]}}]}"#,
            r#"{"choices":[{"delta":{},"finish_reason":"stop"}]}"#,
        ],
    ]);
    let mut c = start(&e, &none, &["-p", "go", "--model", "local-model", "--dangerously-skip-permissions"]);
    c.env("KODACT_OPENAI_BASE_URL", &url).env("KODACT_OPENAI_API_KEY", "k").env("KODACT_MAX_RETRIES", "0");
    let (code, out, err) = end(c).await;
    assert_eq!(code, 0, "{out}{err}");
    assert!(e.cwd.join("A").exists() && e.cwd.join("B").exists(), "both calls ran: {err}");
    assert_eq!(out.trim(), "All done 😀 with <think> tags and parts");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_temporary_folder_that_is_gone_adds_nothing_to_a_command_s_output() {
    let e = env();
    std::fs::create_dir(e.cwd.join("sub")).unwrap();
    let bash = |c: &str| MockTurn::tool("Bash", json!({"command": c}));
    let api = MockApi::start(vec![bash("cd sub && echo hi"), bash("basename $PWD"), MockTurn::text("ok")]).await;
    let mut c = start(&e, &api, &["-p", "go", "--dangerously-skip-permissions"]);
    c.env("TMPDIR", "/no/such/folder");
    end(c).await;
    let told = told(&api);
    assert!(told[0].contains("hi") && !told[0].contains("No such file"), "{told:?}");
    assert!(told[1].contains("sub"), "the folder is kept between commands: {told:?}");
}

/// The answer that couldn't be written is a failure: a script went on with an empty file.
#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread")]
async fn an_answer_a_full_disk_drops_is_a_failure() {
    let e = env();
    for format in ["text", "json"] {
        let api = MockApi::start(vec![MockTurn::text("the answer")]).await;
        let mut c = start(&e, &api, &["-p", "go", "--output-format", format]);
        c.stdout(std::fs::OpenOptions::new().write(true).open("/dev/full").unwrap());
        let child = c.spawn().unwrap();
        let out = child.wait_with_output().await.unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(1), "{format}: {err}");
        assert!(err.contains("cannot write the output"), "{err}");
    }
}

/// What a command prints is saved and sent: KodAct's own key is not part of it.
#[tokio::test(flavor = "multi_thread")]
async fn a_command_s_output_does_not_hold_kodact_s_own_key() {
    let e = env();
    let api = MockApi::start(vec![
        MockTurn::tool("Bash", json!({"command": "env; echo ${#KODACT_API_KEY}"})),
        MockTurn::text("ok"),
    ])
    .await;
    let mut c = start(&e, &api, &["-p", "go", "--dangerously-skip-permissions"]);
    c.env("KODACT_API_KEY", "sk-own-0123456789abcdef");
    end(c).await;
    let told = told(&api);
    assert!(told[0].contains("KODACT_API_KEY=<KODACT_API_KEY>") && told[0].contains("23"), "{told:?}");
    assert!(!told[0].contains("0123456789abcdef"), "{told:?}");
}

/// A server whose template writes `<think>` itself sends only the closing tag: the reasoning was
/// in the answer, and went back to the model as if it had said it.
#[tokio::test(flavor = "multi_thread")]
async fn thinking_only_closed_is_not_the_answer() {
    let e = env();
    let none = MockApi::start(vec![]).await;
    let run = |chunks: Vec<&'static str>| {
        let mut c = start(&e, &none, &["-p", "go", "--model", "local-model"]);
        c.env("KODACT_OPENAI_BASE_URL", server(vec![chunks])).env("KODACT_OPENAI_API_KEY", "k");
        c.env("KODACT_MAX_RETRIES", "0");
        end(c)
    };
    let (_, out, err) = run(vec![
        r#"{"choices":[{"delta":{"content":"The user wants"}}]}"#,
        r#"{"choices":[{"delta":{"content":" a greeting.\n</th"}}]}"#,
        r#"{"choices":[{"delta":{"content":"ink>\n\nHello"}}]}"#,
        r#"{"choices":[{"delta":{"content":" there"},"finish_reason":"stop"}]}"#,
    ])
    .await;
    assert_eq!(out.trim(), "Hello there", "{err}");
    // Nothing before the tag, or the tag at the end of the last line.
    for first in [
        r#"{"choices":[{"delta":{"content":"</think>"}}]}"#,
        r#"{"choices":[{"delta":{"content":"Plan.\nSay hello.</think>"}}]}"#,
    ] {
        let (_, out, err) =
            run(vec![first, r#"{"choices":[{"delta":{"content":"\n\nHello"},"finish_reason":"stop"}]}"#]).await;
        assert_eq!(out.trim(), "Hello", "{first}: {err}");
    }
    let (_, out, _) = run(vec![r#"{"choices":[{"delta":{"content":"</think>Hello"},"finish_reason":"stop"}]}"#]).await;
    assert_eq!(out.trim(), "Hello");
    // About the tag, not ending in it.
    let (_, out, _) = run(vec![
        r#"{"choices":[{"delta":{"content":"<b>x</b> ends with </think>\n\nAnd <think>a</think>\n\nDone"},"finish_reason":"stop"}]}"#,
    ])
    .await;
    assert_eq!(out.trim(), "<b>x</b> ends with </think>\n\nAnd <think>a</think>\n\nDone");
    let (_, out, _) = run(vec![
        r#"{"choices":[{"delta":{"content":"Close it with `</think>`:\n```\nplan\n</think>\n```\nDone"},"finish_reason":"stop"}]}"#,
    ])
    .await;
    assert_eq!(out.trim(), "Close it with `</think>`:\n```\nplan\n</think>\n```\nDone");
}

/// A `KODACT.md` saved in another encoding was left out without a word.
#[tokio::test(flavor = "multi_thread")]
async fn instructions_in_another_encoding_are_read() {
    let e = env();
    let text = "Always answer in fran\u{e7}ais.\n";
    let wide =
        |mark: [u8; 2], of: fn(u16) -> [u8; 2]| [mark.to_vec(), text.encode_utf16().flat_map(of).collect()].concat();
    for (name, bytes) in [
        ("latin-1", text.chars().map(|c| c as u8).collect::<Vec<u8>>()),
        ("utf-16 le", wide([0xFF, 0xFE], u16::to_le_bytes)),
        ("utf-16 be", wide([0xFE, 0xFF], u16::to_be_bytes)),
    ] {
        std::fs::write(e.cwd.join("KODACT.md"), bytes).unwrap();
        let api = MockApi::start(vec![MockTurn::text("ok")]).await;
        let (_, _, err) = end(start(&e, &api, &["-p", "go"])).await;
        assert!(api.requests()[0].to_string().contains("Always answer in fran\u{e7}ais."), "{name}: {err}");
    }
}

/// Slips of open models in a call's arguments cost a turn each: they are repaired.
#[tokio::test(flavor = "multi_thread")]
async fn slips_in_a_calls_arguments_are_repaired() {
    for arguments in [
        r#"{"command": "echo ok > made",}"#,
        r#"{"command": "echo ok > made", "run_in_background": False}"#,
        "```json\n{\"command\": \"echo ok > made\"}\n```",
        r#""{\"command\": \"echo ok > made\"}""#,
    ] {
        let e = env();
        let call = json!({"choices": [{"delta": {"tool_calls": [{"index": 0, "id": "a", "type": "function",
            "function": {"name": "Bash", "arguments": arguments}}]}, "finish_reason": "tool_calls"}]});
        let call: &'static str = call.to_string().leak();
        let done = r#"{"choices":[{"delta":{"content":"done"},"finish_reason":"stop"}]}"#;
        let none = MockApi::start(vec![]).await;
        let url = server(vec![vec![call], vec![done]]);
        let mut c = start(&e, &none, &["-p", "go", "--model", "local-model", "--dangerously-skip-permissions"]);
        c.env("KODACT_OPENAI_BASE_URL", &url).env("KODACT_OPENAI_API_KEY", "k").env("KODACT_MAX_RETRIES", "0");
        let (_, _, err) = end(c).await;
        assert!(e.cwd.join("made").exists(), "{arguments}: {err}");
    }
}
