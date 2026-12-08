use super::*;

fn runner(hooks: Value) -> (HookRunner, tempfile::TempDir) {
    let d = tempfile::tempdir().unwrap();
    let (cfg, errs) = HooksConfig::from_settings(Some(&hooks));
    assert!(errs.is_empty(), "{errs:?}");
    let base =
        HookBase { session_id: "s".into(), transcript_path: None, cwd: d.path().into(), project_dir: d.path().into() };
    (HookRunner::new(cfg, base), d)
}

fn cmd(event: &str, matcher: Option<&str>, command: &str) -> Value {
    let mut m = json!({"hooks": [{"type": "command", "command": command}]});
    if let Some(p) = matcher {
        m["matcher"] = json!(p);
    }
    json!({ event: [m] })
}

#[tokio::test]
async fn c11_exit2_semantics_per_event() {
    // The runner reports the block; each event's effect is fixed by exit2_effect().
    let (r, _d) = runner(cmd("PreToolUse", Some("Bash"), "echo 'no rm' >&2; exit 2"));
    let c = CancellationToken::new();
    let o = r.run(HookEvent::PreToolUse, Some("Bash"), "default", json!({"tool_name": "Bash"}), &c).await;
    assert_eq!(o.blocked.as_deref(), Some("no rm"));
    let o = r.run(HookEvent::PreToolUse, Some("Edit"), "default", json!({}), &c).await;
    assert_eq!(o.ran, 0, "matcher must not match Edit");

    assert_eq!(HookEvent::PreToolUse.exit2_effect(), Exit2Effect::BlockToModel);
    assert_eq!(HookEvent::PostToolUse.exit2_effect(), Exit2Effect::FeedbackToModel);
    assert_eq!(HookEvent::PostToolUseFailure.exit2_effect(), Exit2Effect::FeedbackToModel);
    assert_eq!(HookEvent::UserPromptSubmit.exit2_effect(), Exit2Effect::BlockToUser);
    assert_eq!(HookEvent::Stop.exit2_effect(), Exit2Effect::BlockToModel);
    assert_eq!(HookEvent::SubagentStop.exit2_effect(), Exit2Effect::BlockToModel);
    for e in [HookEvent::PreCompact, HookEvent::Notification, HookEvent::SessionStart, HookEvent::SessionEnd] {
        assert_eq!(e.exit2_effect(), Exit2Effect::UserOnly);
    }

    // Other non-zero exit codes are non-blocking errors shown to the user.
    let (r, _d) = runner(cmd("Stop", None, "echo oops >&2; exit 1"));
    let o = r.run(HookEvent::Stop, None, "default", json!({}), &c).await;
    assert!(o.blocked.is_none());
    assert!(o.user_messages[0].contains("oops"));
}

#[tokio::test]
async fn c11_json_permission_decision() {
    let script = r#"cat >/dev/null; echo '{"hookSpecificOutput":{"hookEventName":"PreToolUse","permissionDecision":"allow","permissionDecisionReason":"ok","updatedInput":{"command":"ls -la"}}}'"#;
    let hooks = json!({"PreToolUse": [
        {"matcher": "Bash", "hooks": [{"type": "command", "command": script}]},
        {"matcher": "Bash", "hooks": [{"type": "command", "command": "echo '{\"hookSpecificOutput\":{\"permissionDecision\":\"deny\",\"permissionDecisionReason\":\"policy\"}}'"}]}
    ]});
    let (r, _d) = runner(hooks);
    let o = r.run(HookEvent::PreToolUse, Some("Bash"), "default", json!({}), &CancellationToken::new()).await;
    assert_eq!(o.ran, 2);
    assert_eq!(o.permission, Some(("deny".into(), "policy".into())), "deny outranks allow");
    assert_eq!(o.updated_input, Some(json!({"command": "ls -la"})));
}

#[tokio::test]
async fn stdin_carries_event_and_stdout_becomes_context() {
    let (r, _d) = runner(cmd(
        "UserPromptSubmit",
        None,
        r#"python3 -c 'import sys,json; d=json.load(sys.stdin); print("event="+d["hook_event_name"]+" prompt="+d["prompt"])'"#,
    ));
    let o = r.run(HookEvent::UserPromptSubmit, None, "plan", json!({"prompt": "hi"}), &CancellationToken::new()).await;
    assert_eq!(o.additional_context, vec!["event=UserPromptSubmit prompt=hi".to_string()]);
}

#[tokio::test]
async fn continue_false_and_block_decision() {
    let (r, _d) = runner(cmd(
        "PostToolUse",
        None,
        r#"echo '{"continue": false, "stopReason": "enough", "decision": "block", "reason": "lint failed"}'"#,
    ));
    let o = r.run(HookEvent::PostToolUse, Some("Edit"), "default", json!({}), &CancellationToken::new()).await;
    assert_eq!(o.stop.as_deref(), Some("enough"));
    assert_eq!(o.blocked.as_deref(), Some("lint failed"));
}

#[tokio::test]
async fn timeouts_are_non_blocking() {
    let hooks = json!({"Notification": [{"hooks": [{"type": "command", "command": "sleep 5", "timeout": 0.2}]}]});
    let (r, _d) = runner(hooks);
    let start = std::time::Instant::now();
    let o = r.run(HookEvent::Notification, None, "default", json!({}), &CancellationToken::new()).await;
    assert!(start.elapsed() < Duration::from_secs(3));
    assert!(o.blocked.is_none());
    assert!(o.user_messages[0].contains("timed out"));
}

#[test]
fn matchers() {
    let m = Matcher { pattern: Some("Edit|Write".into()), hooks: vec![] };
    assert!(
        m.matches(Some("Edit"))
            && m.matches(Some("Write"))
            && !m.matches(Some("Bash"))
            && !m.matches(Some("MultiEditX"))
    );
    let mcp = Matcher { pattern: Some("mcp__github__.*".into()), hooks: vec![] };
    assert!(mcp.matches(Some("mcp__github__create_issue")));
    assert!(Matcher { pattern: None, hooks: vec![] }.matches(None));
    let (_, errs) = HooksConfig::from_settings(Some(&json!({"Bogus": []})));
    assert_eq!(errs.len(), 1);
}

/// A host caller that records each call and answers with `answer(callback_id)`.
fn recording_host(
    answer: impl Fn(&str) -> Option<Value> + Send + Sync + 'static,
) -> (HostCaller, Arc<std::sync::Mutex<Vec<HostHookCall>>>) {
    let seen = Arc::new(std::sync::Mutex::new(vec![]));
    let log = seen.clone();
    let answer = Arc::new(answer);
    let caller: HostCaller = Arc::new(move |call: HostHookCall| {
        log.lock().unwrap().push(call.clone());
        let reply = answer(&call.callback_id);
        Box::pin(async move {
            match reply {
                Some(v) => Ok(v),
                // No answer: wait until withdrawn.
                None => {
                    call.cancel.cancelled().await;
                    Err("withdrawn".into())
                }
            }
        })
    });
    (caller, seen)
}

#[tokio::test]
async fn host_hooks_run_by_matcher_and_read_like_hook_json() {
    let (mut r, _d) = runner(json!({}));
    let (caller, seen) = recording_host(|id| {
        Some(match id {
            "deny" => json!({"hookSpecificOutput": {"hookEventName": "PreToolUse", "permissionDecision": "deny",
                              "permissionDecisionReason": "guard"}}),
            _ => json!({"async": true}),
        })
    });
    let errors = r.host.register(
        &json!({"PreToolUse": [{"matcher": "Bash", "hookCallbackIds": ["deny", "later"]},
                               {"matcher": "Edit", "hookCallbackIds": ["edit"]}],
                "NoSuchEvent": [{"hookCallbackIds": ["x"]}]}),
        caller,
    );
    assert_eq!(errors, vec!["unknown hook event NoSuchEvent".to_string()]);
    // The user's `disableAllHooks` turns off hook commands, not the host's own hooks.
    r.disabled = true;
    let c = CancellationToken::new();
    let o = r
        .run(HookEvent::PreToolUse, Some("Bash"), "default", json!({"tool_name": "Bash", "tool_use_id": "tu_1"}), &c)
        .await;
    assert_eq!(o.permission, Some(("deny".into(), "guard".into())));
    assert_eq!(o.ran, 2);
    let calls = seen.lock().unwrap();
    assert_eq!(calls.iter().map(|c| c.callback_id.as_str()).collect::<Vec<_>>(), ["deny", "later"]);
    assert_eq!(calls[0].tool_use_id.as_deref(), Some("tu_1"));
    assert_eq!(calls[0].input["hook_event_name"], "PreToolUse");
    assert_eq!(calls[0].input["session_id"], "s");
}

#[tokio::test]
async fn a_host_hook_that_never_answers_times_out_and_is_withdrawn() {
    let (r, _d) = runner(json!({}));
    let (caller, seen) = recording_host(|_| None);
    r.host.register(&json!({"Stop": [{"hookCallbackIds": ["slow"], "timeout": 0.05}]}), caller);
    let o = r.run(HookEvent::Stop, None, "default", json!({}), &CancellationToken::new()).await;
    assert!(o.user_messages[0].contains("timed out"), "{:?}", o.user_messages);
    assert!(o.blocked.is_none());
    assert!(seen.lock().unwrap()[0].cancel.is_cancelled(), "the request must be withdrawn");
}

/// A one-request-at-a-time HTTP server: each request is recorded (head and body) and answered
/// with `status` and `body`.
async fn http_server(status: u16, body: &'static str) -> (String, Arc<std::sync::Mutex<Vec<String>>>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/hook", listener.local_addr().unwrap());
    let seen: Arc<std::sync::Mutex<Vec<String>>> = Default::default();
    let log = seen.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else { return };
            let mut buf = Vec::new();
            let mut chunk = [0u8; 4096];
            // Read the head, then as many body bytes as content-length says.
            loop {
                let n = sock.read(&mut chunk).await.unwrap_or(0);
                if n == 0 {
                    break;
                }
                buf.extend_from_slice(&chunk[..n]);
                let text = String::from_utf8_lossy(&buf).to_string();
                if let Some(end) = text.find("\r\n\r\n") {
                    let len = text[..end]
                        .lines()
                        .find_map(|l| {
                            l.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().to_string())
                        })
                        .and_then(|v| v.parse::<usize>().ok())
                        .unwrap_or(0);
                    if buf.len() >= end + 4 + len {
                        break;
                    }
                }
            }
            log.lock().unwrap().push(String::from_utf8_lossy(&buf).to_string());
            let reply = format!(
                "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = sock.write_all(reply.as_bytes()).await;
        }
    });
    (url, seen)
}

#[tokio::test]
async fn http_hooks_post_the_event_and_read_the_answer_like_hook_json() {
    let (url, seen) = http_server(
        200,
        r#"{"hookSpecificOutput":{"hookEventName":"PreToolUse","permissionDecision":"deny","permissionDecisionReason":"GUARD over http"}}"#,
    )
    .await;
    std::env::set_var("KODACT_TEST_HOOK_TOKEN", "t0k3n");
    let hooks = json!({"PreToolUse": [{"matcher": "Bash", "hooks": [{
        "type": "http", "url": url,
        "headers": {"Authorization": "Bearer $KODACT_TEST_HOOK_TOKEN", "X-Leak": "${HOME}"},
        "allowedEnvVars": ["KODACT_TEST_HOOK_TOKEN"], "timeout": 5
    }]}]});
    let (r, _d) = runner(hooks);
    let o = r
        .run(HookEvent::PreToolUse, Some("Bash"), "default", json!({"tool_name": "Bash"}), &CancellationToken::new())
        .await;
    assert_eq!(o.ran, 1);
    assert_eq!(o.permission, Some(("deny".into(), "GUARD over http".into())));
    let req = seen.lock().unwrap()[0].clone();
    assert!(req.starts_with("POST /hook "), "{req}");
    assert!(req.to_ascii_lowercase().contains("authorization: bearer t0k3n"), "{req}");
    // A variable the hook did not list is never read into a request.
    assert!(req.to_ascii_lowercase().contains("x-leak: \r\n"), "{req}");
    assert!(req.contains(r#""hook_event_name":"PreToolUse""#) && req.contains(r#""tool_name":"Bash""#), "{req}");
}

#[tokio::test]
async fn an_http_hook_that_fails_is_a_non_blocking_error() {
    let (url, _seen) = http_server(500, "boom").await;
    let hooks = json!({"Stop": [{"hooks": [{"type": "http", "url": url, "timeout": 5}]}]});
    let (r, _d) = runner(hooks);
    let o = r.run(HookEvent::Stop, None, "default", json!({}), &CancellationToken::new()).await;
    assert!(o.blocked.is_none() && o.stop.is_none());
    assert!(o.user_messages[0].contains("answered 500"), "{:?}", o.user_messages);
}

#[test]
fn header_values_read_only_the_listed_variables() {
    let env = |n: &str| Some(format!("<{n}>"));
    let allowed = vec!["A".to_string()];
    assert_eq!(expand_header("x $A ${A} $B ${B}", &allowed, env), "x <A> <A>  ");
    let (_, errs) = HooksConfig::from_settings(Some(&json!({"Stop": [{"hooks": [{"type": "http"}]}]})));
    assert_eq!(errs, ["Stop: an http hook needs a url"]);
}
