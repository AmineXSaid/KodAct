//! The finish tool and the held summary (docs/research/harness-study, L3 and O3).

use super::*;

// Written before the changes and ignored until they land; see evals/tasks/finish-claim and the
// small-window compaction tasks.

fn tool_names(req: &kodact_types::MessagesRequest) -> Vec<String> {
    req.tools.iter().map(|t| t.name.clone()).collect()
}

fn system_events(h: &Harness, name: &str) -> Vec<Value> {
    h.sink
        .take()
        .into_iter()
        .filter_map(|ev| match ev {
            EngineEvent::System { subtype, data } if subtype == name => Some(data),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn an_unattended_run_ends_with_the_finish_tool_and_records_its_claim() {
    let unattended = EngineConfig { autonomous: true, ..Default::default() };
    let h = Harness::new(vec![
        MockTurn::tool("Bash", json!({"command": "echo ok"})),
        finish_turn("Fixed both bugs; the tests pass."),
    ]);
    let mut e = h.engine_with(unattended, PermissionMode::BypassPermissions, Arc::new(DenyPrompter), json!({}));
    let r = e.submit(prompt("task")).await;
    assert_eq!(r.subtype, ResultSubtype::Success);
    assert_eq!(r.result.as_deref(), Some("Fixed both bugs; the tests pass."), "the summary is the answer");
    let reqs = h.provider.requests();
    assert_eq!(reqs.len(), 2, "the finish call ends the run: no request after it");
    assert!(tool_names(&reqs[0]).contains(&"Finish".to_string()));
    let claims = system_events(&h, "finish");
    assert_eq!(claims.len(), 1);
    assert_eq!(claims[0]["verified"], true);
    assert!(h.transcript_text().contains("\"verified\":true"), "a resumed session and kodact-eval see the claim");
}

#[tokio::test]
async fn the_finish_tool_is_offered_only_in_unattended_runs_and_a_plain_reply_still_ends_as_before() {
    let h = Harness::new(vec![MockTurn::text("hello")]);
    let mut e = h.engine();
    e.submit(prompt("hi")).await;
    assert!(!tool_names(&h.provider.requests()[0]).contains(&"Finish".to_string()), "a person ends the turn");

    // Unattended, a reply without the tool is sent back once to attempt, and a reply that did
    // work and ends in plain text is asked once for Finish. A second plain reply ends the run.
    let unattended = EngineConfig { autonomous: true, ..Default::default() };
    let h = Harness::new(vec![
        MockTurn::text("That isn't practical."),
        MockTurn::tool("Bash", json!({"command": "ls"})),
        MockTurn::text("Done."),
        MockTurn::text("Done, really."),
    ]);
    let mut e = h.engine_with(unattended, PermissionMode::BypassPermissions, Arc::new(DenyPrompter), json!({}));
    assert_eq!(e.submit(prompt("task")).await.result.as_deref(), Some("Done, really."));
    let reqs = h.provider.requests();
    assert_eq!(reqs.len(), 4);
    assert!(last_user_text(&reqs[3]).contains("didn't call it"), "{}", last_user_text(&reqs[3]));
    assert!(system_events(&h, "finish").is_empty());
}

/// A harness whose model answers by request: a summary request (`tool_choice: none`) gets
/// `summary`; every other request takes the next of `turns`.
fn responding(turns: Vec<MockTurn>, summary: &'static str) -> Harness {
    let queue = Arc::new(Mutex::new(std::collections::VecDeque::from(turns)));
    let provider = MockProvider::with_responder(move |req| {
        if req.tool_choice == Some(json!({"type": "none"})) {
            return MockTurn::text(summary);
        }
        queue.lock().unwrap().pop_front().unwrap_or_else(|| MockTurn::text("(script exhausted)"))
    });
    Harness {
        dir: tempfile::tempdir().unwrap(),
        provider: Arc::new(provider),
        sink: Arc::new(VecSink::default()),
        log: Arc::new(Mutex::new(vec![])),
        spill: false,
    }
}

fn summary_requests(h: &Harness) -> usize {
    h.provider.requests().iter().filter(|r| r.tool_choice == Some(json!({"type": "none"}))).count()
}

#[tokio::test]
async fn on_a_small_window_the_summary_is_written_ahead_and_applied_when_compaction_is_due() {
    // Window 24k: compaction is due at 15k. 12.5k is past the lead but not due yet.
    let h = responding(
        vec![
            MockTurn::tool("Bash", json!({"command": "echo first-step"})).with_usage(usage(12_500)),
            MockTurn::tool("Bash", json!({"command": "echo second-step"})).with_usage(usage(15_500)),
            MockTurn::text("done"),
        ],
        "<summary>held summary of the first step</summary>",
    );
    let ahead = EngineConfig { background_summary: true, ..small_window() };
    let mut e = h.engine_with(ahead, PermissionMode::BypassPermissions, Arc::new(DenyPrompter), json!({}));
    let r = e.submit(prompt("run the two steps")).await;
    assert_eq!(r.result.as_deref(), Some("done"));
    assert_eq!(summary_requests(&h), 1, "one summary, written ahead; none at the limit");
    assert!(h.transcript_text().contains("compact_boundary"), "applied once compaction was due");
    let last = h.provider.requests().into_iter().rfind(|r| r.tool_choice.is_none()).unwrap();
    let text = serde_json::to_string(&last.messages).unwrap();
    assert!(text.contains("held summary of the first step"), "the held summary is in the conversation");
    assert!(text.contains("echo second-step"), "what came after the summary is kept word for word");
    assert!(text.contains("run the two steps"), "the person's request is carried word for word");
}

/// `compaction.model` writes the summary: a session's model that reasons until its cap and
/// writes nothing (quick-thinking, 2026-11-17: 34 empty summaries) no longer decides whether the
/// run compacts. A summary that model can't write is written by the session's model, as without
/// the setting; on a large window nothing is written at all (docs/goal.md, rule 5).
#[tokio::test]
async fn compaction_summaries_are_written_by_the_summary_model() {
    use kodact_types::StopReason;
    let steps = || {
        vec![
            MockTurn::tool("Bash", json!({"command": "echo first-step"})).with_usage(usage(12_500)),
            MockTurn::tool("Bash", json!({"command": "echo second-step"})).with_usage(usage(15_500)),
            MockTurn::text("done"),
        ]
    };
    // Summaries: the session's model reasons to its cap and writes nothing; `summarizer` writes
    // one, unless `broken` makes it fail too.
    let harness = |broken: bool| {
        let queue = Arc::new(Mutex::new(std::collections::VecDeque::from(steps())));
        let provider = MockProvider::with_responder(move |req| {
            if req.tool_choice == Some(json!({"type": "none"})) {
                if req.model == "summarizer" && !broken {
                    return MockTurn::text("<summary>written by the summarizer</summary>");
                }
                let thinking = ContentBlock::Thinking { thinking: "analysis".into(), signature: "s".into() };
                return MockTurn::blocks(vec![thinking], StopReason::MaxTokens);
            }
            queue.lock().unwrap().pop_front().unwrap_or_else(|| MockTurn::text("(script exhausted)"))
        });
        Harness {
            dir: tempfile::tempdir().unwrap(),
            provider: Arc::new(provider),
            sink: Arc::new(VecSink::default()),
            log: Arc::new(Mutex::new(vec![])),
            spill: false,
        }
    };
    let summaries = |h: &Harness| -> Vec<String> {
        h.provider
            .requests()
            .into_iter()
            .filter(|r| r.tool_choice == Some(json!({"type": "none"})))
            .map(|r| r.model)
            .collect()
    };
    let with = |window: u64| EngineConfig {
        autocompact_window: Some(window),
        summary_model: Some("summarizer".into()),
        ..Default::default()
    };

    // Small window: one summary, by the summarizer, and it is the one in the conversation.
    let h = harness(false);
    let mut e = h.engine_with(with(24_000), PermissionMode::BypassPermissions, Arc::new(DenyPrompter), json!({}));
    assert_eq!(e.submit(prompt("run the two steps")).await.result.as_deref(), Some("done"));
    assert_eq!(summaries(&h), ["summarizer"]);
    let last = h.provider.requests().into_iter().rfind(|r| r.tool_choice.is_none()).unwrap();
    let text = serde_json::to_string(&last.messages).unwrap();
    assert!(text.contains("written by the summarizer") && text.contains("run the two steps"), "{text}");
    assert!(!h.transcript_text().contains("compact_failed"));

    // The summarizer fails too: its failure is named, then the session's model takes over as
    // without the setting (two tries, then KodAct's own note), and the run goes on.
    let h = harness(true);
    let mut e = h.engine_with(with(24_000), PermissionMode::BypassPermissions, Arc::new(DenyPrompter), json!({}));
    assert_eq!(e.submit(prompt("run the two steps")).await.result.as_deref(), Some("done"));
    let asked = summaries(&h);
    assert_eq!(asked[0], "summarizer");
    assert!(asked[1..].iter().all(|m| m != "summarizer") && asked.len() == 3, "{asked:?}");
    let failed = system_events(&h, "compact_failed");
    assert_eq!(failed[0]["model"], "summarizer", "{failed:?}");
    assert!(failed[1..].iter().all(|f| f.get("model").is_none()), "the session's own tries name no model");

    // Large window: nothing is due, so no summary is written by either model.
    let h = harness(false);
    let mut e = h.engine_with(with(1_000_000), PermissionMode::BypassPermissions, Arc::new(DenyPrompter), json!({}));
    assert_eq!(e.submit(prompt("run the two steps")).await.result.as_deref(), Some("done"));
    assert!(summaries(&h).is_empty());
}

#[tokio::test]
async fn on_a_large_window_the_same_conversation_writes_no_summary() {
    let h = responding(
        vec![
            MockTurn::tool("Bash", json!({"command": "echo first-step"})).with_usage(usage(12_500)),
            MockTurn::tool("Bash", json!({"command": "echo second-step"})).with_usage(usage(15_500)),
            MockTurn::text("done"),
        ],
        "<summary>unused</summary>",
    );
    let large = EngineConfig { autocompact_window: Some(1_000_000), background_summary: true, ..Default::default() };
    let mut e = h.engine_with(large, PermissionMode::BypassPermissions, Arc::new(DenyPrompter), json!({}));
    assert_eq!(e.submit(prompt("run the two steps")).await.result.as_deref(), Some("done"));
    assert_eq!(summary_requests(&h), 0, "far from the limit: nothing is written ahead");
    assert!(!h.transcript_text().contains("compact_boundary"));
}

#[tokio::test]
async fn a_held_summary_keeps_the_messages_after_it_without_their_reasoning() {
    use kodact_types::StopReason;
    let thinking_step = MockTurn::blocks(
        vec![
            ContentBlock::Thinking { thinking: "plan the second step".into(), signature: "sig".into() },
            ContentBlock::ToolUse {
                id: "toolu_second".into(),
                name: "Bash".into(),
                input: json!({"command": "echo second-step"}),
                cache_control: None,
                provider: None,
            },
        ],
        StopReason::ToolUse,
    )
    .with_usage(usage(15_500));
    let h = responding(
        vec![
            MockTurn::tool("Bash", json!({"command": "echo first-step"})).with_usage(usage(12_500)),
            thinking_step,
            MockTurn::text("done"),
        ],
        "<summary>held summary of the first step</summary>",
    );
    let ahead = EngineConfig { background_summary: true, ..small_window() };
    let mut e = h.engine_with(ahead, PermissionMode::BypassPermissions, Arc::new(DenyPrompter), json!({}));
    e.submit(prompt("run the two steps")).await;
    let last = h.provider.requests().into_iter().rfind(|r| r.tool_choice.is_none()).unwrap();
    let text = serde_json::to_string(&last.messages).unwrap();
    assert!(text.contains("toolu_second"), "the step after the summary is kept");
    assert!(!text.contains("plan the second step"), "its reasoning, written about the replaced part, is not");
    assert!(h.transcript_text().contains("summary_ahead_applied"));
}

#[tokio::test]
async fn without_the_setting_no_summary_is_written_ahead() {
    let h = responding(
        vec![
            MockTurn::tool("Bash", json!({"command": "echo first-step"})).with_usage(usage(12_500)),
            MockTurn::text("done"),
        ],
        "<summary>unused</summary>",
    );
    let mut e = h.engine_with(small_window(), PermissionMode::BypassPermissions, Arc::new(DenyPrompter), json!({}));
    e.submit(prompt("step")).await;
    assert_eq!(summary_requests(&h), 0, "below the threshold, today's behaviour: nothing is written");
}

#[tokio::test]
async fn finish_with_other_tools_is_refused_and_unchecked_changes_send_the_model_back() {
    let unattended = || EngineConfig { autonomous: true, ..Default::default() };
    // Called with another tool: refused, nothing ends, the model calls it again alone.
    let h = Harness::new(vec![
        MockTurn::tools(&[
            ("Bash", json!({"command": "echo ok"})),
            ("Finish", json!({"summary": "too early", "requirements": [], "verified": true})),
        ]),
        MockTurn::tool(
            "Finish",
            json!({"summary": "done after reading", "verified": false, "requirements": [
                {"requirement": "the task", "scope": "", "evidence": "read the output", "met": true},
            ]}),
        ),
    ]);
    let mut e = h.engine_with(unattended(), PermissionMode::BypassPermissions, Arc::new(DenyPrompter), json!({}));
    let r = e.submit(prompt("task")).await;
    assert_eq!(r.result.as_deref(), Some("done after reading"));
    assert_eq!(r.finish.as_ref().unwrap()["verified"], false);
    let second = &h.provider.requests()[1];
    assert!(serde_json::to_string(&second.messages).unwrap().contains("Finish was not accepted"));

    // Changes no check has run on: the verification reminder answers the Finish, the claim is
    // dropped, and only the Finish that ends the run counts.
    let h = Harness::new(vec![]);
    let f = h.cwd().join("a.py");
    h.provider.push(MockTurn::tool("Write", json!({"file_path": f, "content": "x = 1\n"})));
    h.provider.push(MockTurn::tool("Finish", json!({"summary": "first claim", "verified": true})));
    h.provider.push(MockTurn::tool("Bash", json!({"command": "true"})));
    h.provider.push(MockTurn::tool("Finish", json!({"summary": "checked", "verified": true})));
    let cfg = EngineConfig { autonomous: true, ..verifying(&["true"]) };
    let mut e = h.engine_with(cfg, PermissionMode::BypassPermissions, Arc::new(DenyPrompter), json!({}));
    let r = e.submit(prompt("write a.py")).await;
    let reqs = h.provider.requests();
    assert_eq!(reqs.len(), 4, "the first Finish was sent back");
    assert!(last_user_text(&reqs[2]).contains("a.py"), "the reminder names the unchecked file");
    assert_eq!(r.result.as_deref(), Some("checked"));
    assert_eq!(system_events(&h, "finish").len(), 1, "only the claim that ended the run is recorded");
}

/// A Finish whose claim lists a requirement it doesn't show met is answered with it, once a
/// turn and while the run has time for another try: the claim is dropped, the model goes on,
/// and its next Finish ends the run. A claim can't be stronger than its parts: `verified` true
/// next to a requirement not met is recorded false.
#[tokio::test]
async fn a_finish_listing_a_requirement_not_met_is_answered_with_it_while_there_is_time() {
    let finish = |summary: &str, list_met: bool| {
        MockTurn::tool(
            "Finish",
            json!({"summary": summary, "verified": true, "requirements": [
                {"requirement": "out.csv exists", "evidence": "`ls out.csv` listed it", "met": true},
                {"requirement": "coords_x: a list of x coordinates", "evidence": "the column holds tuples", "met": list_met},
            ]}),
        )
    };
    // (claims recorded, answers with the requirements not met), from one read of the events.
    let counts = |h: &Harness| {
        let events = h.sink.take();
        let of = |name: &str, kind: Option<&str>| {
            events
                .iter()
                .filter(|ev| {
                    matches!(ev, EngineEvent::System { subtype, data }
                        if subtype == name && kind.is_none_or(|k| data["kind"] == k))
                })
                .count()
        };
        (of("finish", None), of("verification", Some("unmet_requirements")))
    };
    let unattended = |time_limit| EngineConfig { autonomous: true, time_limit, ..Default::default() };
    let limit = |used: u64| TimeLimit {
        started: std::time::Instant::now() - Duration::from_secs(used),
        total: Duration::from_secs(1000),
    };

    // No time limit: answered, the model meets it, and the second Finish ends the run.
    let h = Harness::new(vec![
        MockTurn::tool("Bash", json!({"command": "echo ok"})),
        finish("Wrote out.csv.", false),
        MockTurn::tool("Bash", json!({"command": "echo fixed"})),
        finish("Wrote out.csv with lists.", true),
    ]);
    let mut e = h.engine_with(unattended(None), PermissionMode::BypassPermissions, Arc::new(DenyPrompter), json!({}));
    let r = e.submit(prompt("Write out.csv; coords_x is a list of x coordinates.")).await;
    let reqs = h.provider.requests();
    assert_eq!(reqs.len(), 4, "the first Finish was answered");
    let note = last_user_text(&reqs[2]);
    assert!(note.contains("requirements not shown met"), "{note}");
    assert!(note.contains("- coords_x: a list of x coordinates (evidence: the column holds tuples)"), "{note}");
    assert!(!note.contains("out.csv exists"), "only what isn't met: {note}");
    assert!(!note.contains("Time:"), "no limit, no clock: {note}");
    assert_eq!(r.result.as_deref(), Some("Wrote out.csv with lists."));
    assert_eq!(r.finish.as_ref().unwrap()["verified"], true);
    assert_eq!(counts(&h), (1, 1), "only the claim that ended the run is recorded");

    // Once a turn: a second Finish still listing it ends the run, and records verified false.
    // With most of a time limit left, the answer gives the time used and left.
    let h = Harness::new(vec![
        MockTurn::tool("Bash", json!({"command": "echo ok"})),
        finish("first", false),
        finish("second", false),
    ]);
    let cfg = unattended(Some(limit(100)));
    let mut e = h.engine_with(cfg, PermissionMode::BypassPermissions, Arc::new(DenyPrompter), json!({}));
    let r = e.submit(prompt("task")).await;
    assert_eq!(h.provider.requests().len(), 3);
    let note = last_user_text(&h.provider.requests()[2]);
    assert!(note.contains("of 16m40s used") && note.contains("left."), "{note}");
    assert_eq!(r.result.as_deref(), Some("second"));
    assert_eq!(r.finish.as_ref().unwrap()["verified"], false, "the claim is no stronger than its parts");
    assert_eq!(r.finish.as_ref().unwrap()["requirements"].as_array().unwrap().len(), 2);
    assert_eq!(counts(&h), (1, 1));

    // In the run's last fifth there is no time for another try: the first Finish ends the run.
    // Reminders off: the same.
    for (cfg, why) in [
        (unattended(Some(limit(850))), "last fifth"),
        (EngineConfig { reminders: false, ..unattended(None) }, "reminders off"),
    ] {
        let h = Harness::new(vec![MockTurn::tool("Bash", json!({"command": "echo ok"})), finish("only", false)]);
        let mut e = h.engine_with(cfg, PermissionMode::BypassPermissions, Arc::new(DenyPrompter), json!({}));
        let r = e.submit(prompt("task")).await;
        assert_eq!(h.provider.requests().len(), 2, "{why}");
        assert_eq!(r.finish.as_ref().unwrap()["verified"], false, "{why}");
        assert_eq!(counts(&h), (1, 0), "{why}");
    }

    // Every requirement met: the Finish ends the run at once, as before the list.
    let h = Harness::new(vec![MockTurn::tool("Bash", json!({"command": "echo ok"})), finish("all met", true)]);
    let mut e = h.engine_with(unattended(None), PermissionMode::BypassPermissions, Arc::new(DenyPrompter), json!({}));
    let r = e.submit(prompt("task")).await;
    assert_eq!(h.provider.requests().len(), 2);
    assert_eq!(r.finish.as_ref().unwrap()["verified"], true);
}

/// Requests whose last user message holds the task-list reminder (`nudges.todoTracking`).
fn todo_reminded(h: &Harness) -> Vec<usize> {
    h.provider
        .requests()
        .iter()
        .enumerate()
        .filter(|(_, r)| last_user_text(r).contains("The task list (TodoWrite) hasn't been updated"))
        .map(|(i, _)| i)
        .collect()
}

/// `nudges.todoTracking`, the reference CLI's cadence: after ten replies without TodoWrite the
/// model is reminded of the task list, with the step's results, and not again for ten replies. As
/// the conversation starts, the list being empty is said with the prompt. Off by default, and
/// with `reminders: false`.
#[tokio::test]
async fn the_task_list_reminder_comes_every_ten_replies_without_todowrite() {
    let run = |cfg: EngineConfig| async move {
        let h = Harness::new(vec![]);
        for i in 0..25 {
            h.provider.push(MockTurn::tool("Bash", json!({"command": format!("echo step {i}")})));
        }
        h.provider.push(MockTurn::text("done"));
        let mut e = h.engine_with(cfg, PermissionMode::BypassPermissions, Arc::new(DenyPrompter), json!({}));
        e.submit(prompt("do the work")).await;
        h
    };
    let h = run(EngineConfig { verify: None, ..nudged_cfg("todoTracking") }).await;
    assert_eq!(todo_reminded(&h), [10, 20], "after the 10th and the 20th reply");
    let told = last_user_text(&h.provider.requests()[10]);
    assert!(told.contains("in the last 10 replies") && told.contains("The list is empty."), "{told}");
    let first = last_user_text(&h.provider.requests()[0]);
    assert!(first.contains("The task list (TodoWrite) is empty") && first.contains("do the work"), "{first}");
    let events = nudges(&h.transcript_text());
    assert_eq!(events.len(), 3, "the empty list, then two reminders");
    assert_eq!(events[0]["empty"], true);
    assert_eq!((events[1]["kind"].as_str(), events[1]["replies"].as_u64()), (Some("todo_tracking"), Some(10)));
    // Off by default, and with the rest of KodAct's reminders.
    let h = run(EngineConfig { verify: None, ..Default::default() }).await;
    assert!(todo_reminded(&h).is_empty() && nudges(&h.transcript_text()).is_empty());
    assert!(!last_user_text(&h.provider.requests()[0]).contains("task list"));
    let h = run(EngineConfig { verify: None, reminders: false, ..nudged_cfg("todoTracking") }).await;
    assert!(todo_reminded(&h).is_empty() && nudges(&h.transcript_text()).is_empty());
}

/// A TodoWrite call starts the count again, and the reminder shows the list as it stands.
#[tokio::test]
async fn a_todowrite_call_starts_the_count_again_and_the_reminder_shows_the_list() {
    let h = Harness::new(vec![]);
    let bash = |i: usize| MockTurn::tool("Bash", json!({"command": format!("echo step {i}")}));
    for i in 0..6 {
        h.provider.push(bash(i));
    }
    let todos = json!({"todos": [
        {"content": "Build it", "status": "completed", "activeForm": "Building it"},
        {"content": "Test it", "status": "in_progress", "activeForm": "Testing it"},
    ]});
    h.provider.push(MockTurn::tool("TodoWrite", todos));
    for i in 0..12 {
        h.provider.push(bash(100 + i));
    }
    h.provider.push(MockTurn::text("done"));
    let cfg = EngineConfig { verify: None, ..nudged_cfg("todoTracking") };
    let mut e = h.engine_with(cfg, PermissionMode::BypassPermissions, Arc::new(DenyPrompter), json!({}));
    e.submit(prompt("build and test it")).await;
    // Replies 1-6, TodoWrite at 7, then ten more: the reminder goes with the 17th reply's results.
    assert_eq!(todo_reminded(&h), [17]);
    let told = last_user_text(&h.provider.requests()[17]);
    assert!(told.contains("The list as it stands:\n- [completed] Build it\n- [in_progress] Test it"), "{told}");
}

/// Every reply counts, with tools or without, and the reminder rides with the next prompt when
/// no tool result comes first: a conversation of questions and answers, as the reference CLI
/// counts it. The empty-list note is for a conversation's start only.
#[tokio::test]
async fn replies_without_tools_count_and_the_reminder_goes_with_the_next_prompt() {
    let h = Harness::new(vec![]);
    for i in 0..12 {
        h.provider.push(MockTurn::text(&format!("answer {i}")));
    }
    let cfg = EngineConfig { verify: None, ..nudged_cfg("todoTracking") };
    let mut e = h.engine_with(cfg, PermissionMode::BypassPermissions, Arc::new(DenyPrompter), json!({}));
    for i in 0..12 {
        e.submit(prompt(&format!("question {i}"))).await;
    }
    // Ten answers without TodoWrite: the 11th question carries the reminder, with the question.
    assert_eq!(todo_reminded(&h), [10]);
    let eleventh = last_user_text(&h.provider.requests()[10]);
    assert!(eleventh.contains("in the last 10 replies") && eleventh.contains("question 10"), "{eleventh}");
    let empty_told = h
        .provider
        .requests()
        .iter()
        .filter(|r| last_user_text(r).contains("The task list (TodoWrite) is empty"))
        .count();
    assert_eq!(empty_told, 1, "only as the conversation starts");
}

/// A Finish that lists no requirements shows nothing met: it is recorded unverified, and the
/// first one of a turn, with time left, is answered with a request for the list (2026-11-22
/// audit: an empty list passed for verified). Near the end of the time it ends the run as is.
#[tokio::test]
async fn a_finish_with_no_requirements_is_unverified_and_asked_for_them() {
    let unattended = |time_limit| EngineConfig { autonomous: true, time_limit, ..Default::default() };
    let bare = || MockTurn::tool("Finish", json!({"summary": "Done.", "requirements": [], "verified": true}));
    let h =
        Harness::new(vec![MockTurn::tool("Bash", json!({"command": "echo ok"})), bare(), finish_turn("Done, listed.")]);
    let mut e = h.engine_with(unattended(None), PermissionMode::BypassPermissions, Arc::new(DenyPrompter), json!({}));
    let r = e.submit(prompt("task")).await;
    let reqs = h.provider.requests();
    assert_eq!(reqs.len(), 3, "the bare Finish was answered");
    assert!(last_user_text(&reqs[2]).contains("lists no requirements"), "{}", last_user_text(&reqs[2]));
    assert_eq!(r.result.as_deref(), Some("Done, listed."));
    assert_eq!(r.finish.as_ref().unwrap()["verified"], true);

    // In the last fifth of the time: no note, and the claim is recorded unverified.
    let late = TimeLimit { started: Instant::now() - Duration::from_secs(900), total: Duration::from_secs(1000) };
    let h = Harness::new(vec![MockTurn::tool("Bash", json!({"command": "echo ok"})), bare()]);
    let mut e =
        h.engine_with(unattended(Some(late)), PermissionMode::BypassPermissions, Arc::new(DenyPrompter), json!({}));
    let r = e.submit(prompt("task")).await;
    assert_eq!(h.provider.requests().len(), 2);
    assert_eq!(r.finish.as_ref().unwrap()["verified"], false, "no requirements, nothing shown met");
}

/// The request for Finish comes once a turn, only after the turn did work, and not near the end
/// of the time or in a sub-agent.
#[tokio::test]
async fn a_plain_ending_is_asked_for_finish_once_and_only_when_it_helps() {
    // No tool call this turn: the attempt reminder's case, not this one.
    let h = Harness::new(vec![MockTurn::text("No."), MockTurn::text("Still no.")]);
    let cfg = EngineConfig { autonomous: true, ..Default::default() };
    let mut e = h.engine_with(cfg, PermissionMode::BypassPermissions, Arc::new(DenyPrompter), json!({}));
    e.submit(prompt("x")).await;
    assert!(!h.transcript_text().contains("didn't call it"));

    // Near the end of the time: the run ends on the plain reply.
    let late = TimeLimit { started: Instant::now() - Duration::from_secs(900), total: Duration::from_secs(1000) };
    let h = Harness::new(vec![MockTurn::tool("Bash", json!({"command": "ls"})), MockTurn::text("done")]);
    let cfg = EngineConfig { autonomous: true, time_limit: Some(late), ..Default::default() };
    let mut e = h.engine_with(cfg, PermissionMode::BypassPermissions, Arc::new(DenyPrompter), json!({}));
    assert_eq!(e.submit(prompt("x")).await.result.as_deref(), Some("done"));
    assert_eq!(h.provider.requests().len(), 2);

    // A sub-agent reports to its parent, which has no Finish to read.
    let h = Harness::new(vec![MockTurn::tool("Bash", json!({"command": "ls"})), MockTurn::text("found it")]);
    let cfg = EngineConfig { autonomous: true, is_subagent: true, ..Default::default() };
    let mut e = h.engine_with(cfg, PermissionMode::BypassPermissions, Arc::new(DenyPrompter), json!({}));
    assert_eq!(e.submit(prompt("x")).await.result.as_deref(), Some("found it"));
    assert_eq!(h.provider.requests().len(), 2);
}

/// A harness whose model answers the Finish check (a request with no tools whose system prompt is
/// the checker's) with `verdict`, and every other request with the next of `turns`.
fn checked(turns: Vec<MockTurn>, verdict: &'static str) -> Harness {
    checked_by(turns, move |_| MockTurn::text(verdict))
}

/// [`checked`], with the check's answer made from its request by `check`.
fn checked_by(
    turns: Vec<MockTurn>,
    check: impl Fn(&kodact_types::MessagesRequest) -> MockTurn + Send + Sync + 'static,
) -> Harness {
    let queue = Arc::new(Mutex::new(std::collections::VecDeque::from(turns)));
    let provider = MockProvider::with_responder(move |req| {
        if req.tools.is_empty() && serde_json::to_string(&req.system).unwrap().contains("independent checker") {
            return check(req);
        }
        queue.lock().unwrap().pop_front().unwrap_or_else(|| MockTurn::text("(script exhausted)"))
    });
    Harness {
        dir: tempfile::tempdir().unwrap(),
        provider: Arc::new(provider),
        sink: Arc::new(VecSink::default()),
        log: Arc::new(Mutex::new(vec![])),
        spill: false,
    }
}

fn check_requests(h: &Harness) -> Vec<kodact_types::MessagesRequest> {
    h.provider.requests().into_iter().filter(|r| r.tools.is_empty()).collect()
}

/// A Finish claiming `verified` gets a separate check against the request: "not met" sends the
/// model back once with the reason, and its next Finish ends the run unchecked.
#[tokio::test]
async fn a_verified_finish_is_checked_and_not_met_sends_the_model_back() {
    let checking = EngineConfig { autonomous: true, finish_check: true, ..Default::default() };
    let not_met =
        r#"{"verdict": "not_met", "evidence": [], "reason": "coords_x holds tuples; the request asks for lists"}"#;
    let h = checked(
        vec![
            MockTurn::tool("Bash", json!({"command": "echo ok"})),
            finish_turn("Wrote out.csv."),
            MockTurn::tool("Bash", json!({"command": "echo fixed"})),
            finish_turn("Wrote out.csv with lists."),
        ],
        not_met,
    );
    let mut e = h.engine_with(checking, PermissionMode::BypassPermissions, Arc::new(DenyPrompter), json!({}));
    let r = e.submit(prompt("Write out.csv; coords_x is a list of x coordinates.")).await;
    assert_eq!(r.result.as_deref(), Some("Wrote out.csv with lists."));
    let checks = check_requests(&h);
    assert_eq!(checks.len(), 1, "once a turn");
    let rules = checks[0].system.iter().map(|b| b.text.as_str()).collect::<String>();
    assert!(
        rules.contains("never require an action that cannot be undone"),
        "the checker is told not to demand extras that can't be undone: {rules}"
    );
    let asked = serde_json::to_string(&checks[0].messages).unwrap();
    assert!(asked.contains("coords_x is a list of x coordinates"), "the request is the goal: {asked}");
    assert!(asked.contains("echo ok"), "the transcript is the evidence");
    let work: Vec<_> = h.provider.requests().into_iter().filter(|r| !r.tools.is_empty()).collect();
    assert_eq!(work.len(), 4);
    let note = last_user_text(&work[2]);
    assert!(note.contains("separate check") && note.contains("tuples"), "{note}");
    assert_eq!(system_events(&h, "finish").len(), 1, "only the claim that ended the run");
}

/// "met", an answer that can't be read, a failed check, an unverified claim or a run near its end:
/// the claim stands and the run ends on it.
#[tokio::test]
async fn the_finish_check_never_holds_back_a_run_it_cannot_judge() {
    let checking = |time_limit| EngineConfig { autonomous: true, finish_check: true, time_limit, ..Default::default() };
    // (the answer, whether it holds no readable verdict: then the check is asked once more)
    for (verdict, unreadable) in [
        (r#"{"verdict": "met", "evidence": ["`echo ok` printed ok"], "reason": "done"}"#, false),
        ("I think it is probably fine", true),
        (r#"{"verdict": "not_met", "evidence": [], "reason": "the output is cut o"#, true),
        (r#"{"verdict": "met", "evidence": [], "reason": "looks done"}"#, false),
        (r#"{"verdict": "unsure", "reason": "?"}"#, true),
        (r#"{"verdict": "impossible", "evidence": [], "reason": "needs network"}"#, false),
    ] {
        let h = checked(vec![MockTurn::tool("Bash", json!({"command": "echo ok"})), finish_turn("Done.")], verdict);
        let mut e = h.engine_with(checking(None), PermissionMode::BypassPermissions, Arc::new(DenyPrompter), json!({}));
        let r = e.submit(prompt("task")).await;
        assert_eq!(r.result.as_deref(), Some("Done."), "{verdict}");
        assert_eq!(check_requests(&h).len(), if unreadable { 2 } else { 1 }, "{verdict}");
        assert_eq!(r.finish.as_ref().unwrap()["verified"], true);
    }
    // A claim that isn't `verified` isn't checked: the model already says what it didn't show.
    let unverified = MockTurn::tool(
        "Finish",
        json!({"summary": "Partly done.", "verified": false, "requirements": [
            {"requirement": "the task", "scope": "", "evidence": "only half ran", "met": true},
        ]}),
    );
    let h = checked(vec![MockTurn::tool("Bash", json!({"command": "echo ok"})), unverified], "{}");
    let mut e = h.engine_with(checking(None), PermissionMode::BypassPermissions, Arc::new(DenyPrompter), json!({}));
    assert_eq!(e.submit(prompt("task")).await.result.as_deref(), Some("Partly done."));
    assert!(check_requests(&h).is_empty());
    // In the last fifth of the time: no check.
    let late = TimeLimit { started: Instant::now() - Duration::from_secs(900), total: Duration::from_secs(1000) };
    let h = checked(vec![MockTurn::tool("Bash", json!({"command": "echo ok"})), finish_turn("Done.")], "{}");
    let mut e =
        h.engine_with(checking(Some(late)), PermissionMode::BypassPermissions, Arc::new(DenyPrompter), json!({}));
    assert_eq!(e.submit(prompt("task")).await.result.as_deref(), Some("Done."));
    assert!(check_requests(&h).is_empty());
    // Off (the engine's default): no check.
    let h = checked(vec![MockTurn::tool("Bash", json!({"command": "echo ok"})), finish_turn("Done.")], "{}");
    let unattended = EngineConfig { autonomous: true, ..Default::default() };
    let mut e = h.engine_with(unattended, PermissionMode::BypassPermissions, Arc::new(DenyPrompter), json!({}));
    e.submit(prompt("task")).await;
    assert!(check_requests(&h).is_empty());
}

/// The Finish check asks for the check model's own reply cap, fitted to its window, not a fixed
/// figure: a reasoning checker reasons from that budget before its verdict. Here it needs 10,000
/// tokens to reason. Where the model's limit holds that, its "not met" sends the model back; where
/// it doesn't, the claim stands as before and the event says the cap cut the verdict off
/// (docs/goal.md, rule 5: a small and a large reply limit).
#[tokio::test]
async fn the_finish_check_reasons_within_the_check_models_own_reply_limit() {
    use kodact_api::models::{configure_limits, Limits};
    use kodact_types::StopReason;
    configure_limits("finish-check-small", Limits { context_window: Some(100_000), max_output: Some(8_192) });
    configure_limits("finish-check-large", Limits { context_window: Some(524_288), max_output: Some(65_536) });
    let reasoning = || ContentBlock::Thinking { thinking: "weighing each requirement".into(), signature: "s".into() };
    for (model, cap, judged) in [("finish-check-small", 8_192u32, false), ("finish-check-large", 65_536, true)] {
        let h = checked_by(
            vec![
                MockTurn::tool("Bash", json!({"command": "echo ok"})),
                finish_turn("Fixed both."),
                MockTurn::tool("Bash", json!({"command": "echo median-fixed"})),
                finish_turn("Fixed both, median checked."),
            ],
            move |req| {
                if req.max_tokens < 10_000 {
                    return MockTurn::blocks(vec![reasoning()], StopReason::MaxTokens);
                }
                let verdict = r#"{"verdict": "not_met", "evidence": [], "reason": "median() was never run"}"#;
                MockTurn::blocks(vec![reasoning(), ContentBlock::text(verdict)], StopReason::EndTurn)
            },
        );
        let cfg = EngineConfig { model: model.into(), autonomous: true, finish_check: true, ..Default::default() };
        let mut e = h.engine_with(cfg, PermissionMode::BypassPermissions, Arc::new(DenyPrompter), json!({}));
        let r = e.submit(prompt("Fix mean() and median().")).await;
        let checks = check_requests(&h);
        // Once a turn; a verdict the cap cut off is asked for once more, alone.
        assert_eq!(checks.len(), if judged { 1 } else { 2 }, "{model}");
        assert!(checks.iter().all(|c| c.max_tokens == cap), "{model}: the model's own reply limit");
        let events = system_events(&h, "verification");
        let check = events.iter().find(|v| v["kind"] == "finish_check").expect("the check is recorded");
        assert_eq!(check["max_tokens"], cap, "{model}");
        if judged {
            assert_eq!(r.result.as_deref(), Some("Fixed both, median checked."), "{model}: sent back once");
            assert_eq!(check["verdict"], "not_met");
        } else {
            assert_eq!(r.result.as_deref(), Some("Fixed both."), "{model}: the claim stands");
            assert_eq!((check["verdict"].as_str(), check["cut_off"].as_bool()), (Some("unclear"), Some(true)));
            assert!(check["reason"].as_str().unwrap().contains("8192-token cap"), "{check}");
        }
    }
}

/// What the finish check recorded: its `finish_check` events.
fn finish_check_events(h: &Harness) -> Vec<Value> {
    system_events(h, "verification").into_iter().filter(|v| v["kind"] == "finish_check").collect()
}

/// A check that stalls past its time box is asked once more for the verdict alone, and its time
/// and tokens are recorded. The box is the run's own pace for a reply (here the floor), so a check
/// that takes minutes costs a few seconds; the turn itself is never cancelled by a timeout.
#[tokio::test]
async fn a_stalled_finish_check_is_asked_once_more_for_the_verdict_alone() {
    let cfg = || EngineConfig {
        autonomous: true,
        finish_check: true,
        time_box_floor: Duration::from_millis(150),
        ..Default::default()
    };
    let not_met = r#"{"verdict": "not_met", "evidence": [], "reason": "out.csv was never written"}"#;
    let h = checked_by(
        vec![
            MockTurn::tool("Bash", json!({"command": "echo ok"})),
            finish_turn("Wrote out.csv."),
            MockTurn::tool("Bash", json!({"command": "echo fixed"})),
            finish_turn("Wrote out.csv for real."),
        ],
        move |req| {
            let again = serde_json::to_string(&req.messages).unwrap().contains("Answer now with only the JSON");
            if again {
                MockTurn::text(not_met)
            } else {
                MockTurn::text("slow").with_delay(Duration::from_secs(5))
            }
        },
    );
    let mut e = h.engine_with(cfg(), PermissionMode::BypassPermissions, Arc::new(DenyPrompter), json!({}));
    let t0 = Instant::now();
    let r = e.submit(prompt("Write out.csv.")).await;
    assert!(t0.elapsed() < Duration::from_secs(3), "the stall was cut at the box: {:?}", t0.elapsed());
    assert_eq!(r.result.as_deref(), Some("Wrote out.csv for real."), "the second answer sent the model back");
    assert_eq!(check_requests(&h).len(), 2);
    let events = finish_check_events(&h);
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0]["verdict"], "not_met");
    assert_eq!(events[0]["attempts"], 2);
    assert!(events[0]["secs"].as_f64().unwrap() >= 0.15, "the time spent is recorded: {}", events[0]);
    assert!(events[0]["output_tokens"].as_u64().unwrap() > 0, "{}", events[0]);

    // An answer with no readable verdict is asked again with the end of its reasoning.
    let reasoning =
        || ContentBlock::Thinking { thinking: "comparing the table with the request".into(), signature: "s".into() };
    let verdict = r#"{"verdict": "met", "evidence": ["`echo ok` printed ok"], "reason": "done"}"#;
    let h = checked_by(vec![MockTurn::tool("Bash", json!({"command": "echo ok"})), finish_turn("Done.")], move |req| {
        if serde_json::to_string(&req.messages).unwrap().contains("Answer now with only the JSON") {
            MockTurn::text(verdict)
        } else {
            MockTurn::blocks(vec![reasoning()], kodact_types::StopReason::MaxTokens)
        }
    });
    let mut e = h.engine_with(cfg(), PermissionMode::BypassPermissions, Arc::new(DenyPrompter), json!({}));
    assert_eq!(e.submit(prompt("task")).await.result.as_deref(), Some("Done."));
    let checks = check_requests(&h);
    assert_eq!(checks.len(), 2);
    let again = serde_json::to_string(&checks[1].messages).unwrap();
    assert!(again.contains("comparing the table with the request"), "the reasoning's tail is handed over: {again}");
    assert!(again.contains("only the JSON object"), "{again}");
    assert!(serde_json::to_string(&checks[0].messages).unwrap().contains("Request:"), "the same transcript");
    assert!(again.contains("Request:"), "{again}");
    let events = finish_check_events(&h);
    assert_eq!((events[0]["verdict"].as_str(), events[0]["attempts"].as_u64()), (Some("met"), Some(2)));
}

/// A check that fails twice, by stalling or by giving no verdict, leaves the claim standing, with
/// what it cost recorded; a check that answers at once adds no second request.
#[tokio::test]
async fn a_finish_check_that_fails_twice_leaves_the_claim_standing_and_says_what_it_cost() {
    let cfg = || EngineConfig {
        autonomous: true,
        finish_check: true,
        time_box_floor: Duration::from_millis(150),
        ..Default::default()
    };
    // Stalls on both.
    let h = checked_by(vec![MockTurn::tool("Bash", json!({"command": "echo ok"})), finish_turn("Done.")], |_| {
        MockTurn::text("slow").with_delay(Duration::from_secs(5))
    });
    let mut e = h.engine_with(cfg(), PermissionMode::BypassPermissions, Arc::new(DenyPrompter), json!({}));
    let t0 = Instant::now();
    let r = e.submit(prompt("task")).await;
    assert!(t0.elapsed() < Duration::from_secs(3), "{:?}", t0.elapsed());
    assert_eq!(r.result.as_deref(), Some("Done."), "the claim stands");
    assert_eq!(r.finish.as_ref().unwrap()["verified"], true);
    assert_eq!(check_requests(&h).len(), 2, "one re-ask, no more");
    let events = finish_check_events(&h);
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!((events[0]["verdict"].as_str(), events[0]["attempts"].as_u64()), (Some("timeout"), Some(2)));
    assert!(events[0]["secs"].as_f64().is_some(), "{}", events[0]);
    assert!(events[0]["output_tokens"].is_u64(), "{}", events[0]);
    let given = serde_json::to_string(&e.state.messages).unwrap();
    assert!(!given.contains("separate check"), "no note: {given}");

    // No verdict twice.
    let h = checked(vec![MockTurn::tool("Bash", json!({"command": "echo ok"})), finish_turn("Done.")], "no idea");
    let mut e = h.engine_with(cfg(), PermissionMode::BypassPermissions, Arc::new(DenyPrompter), json!({}));
    assert_eq!(e.submit(prompt("task")).await.result.as_deref(), Some("Done."));
    assert_eq!(check_requests(&h).len(), 2);
    let events = finish_check_events(&h);
    assert_eq!((events[0]["verdict"].as_str(), events[0]["attempts"].as_u64()), (Some("unclear"), Some(2)));
    assert!(events[0]["secs"].as_f64().is_some() && events[0]["output_tokens"].as_u64() == Some(40), "{}", events[0]);

    // A failed request is recorded with its time too, and not asked again.
    let h = checked_by(vec![MockTurn::tool("Bash", json!({"command": "echo ok"})), finish_turn("Done.")], |_| {
        MockTurn::http_error(400, "invalid_request_error")
    });
    let mut e = h.engine_with(cfg(), PermissionMode::BypassPermissions, Arc::new(DenyPrompter), json!({}));
    assert_eq!(e.submit(prompt("task")).await.result.as_deref(), Some("Done."));
    assert_eq!(check_requests(&h).len(), 1);
    let events = finish_check_events(&h);
    assert_eq!((events[0]["verdict"].as_str(), events[0]["attempts"].as_u64()), (Some("error"), Some(1)));
    assert!(events[0]["secs"].as_f64().is_some(), "{}", events[0]);
}

/// The finish check's limits count what the model does: a wait for the first content of twice the
/// run's own reply time, then a box of that time for the reasoning, and an outer limit on the
/// attempt that leaves the answer two boxes more; never more, together, than a quarter of the
/// time left (docs/goal.md, rule 1: from the run, not a constant).
#[test]
fn the_finish_checks_limits_are_the_runs_pace_and_a_share_of_the_time_left() {
    let h = Harness::new(vec![]);
    let boxes = |floor: Duration, limit: Option<TimeLimit>| {
        let cfg = EngineConfig { time_box_floor: floor, time_limit: limit, ..Default::default() };
        let e = h.engine_with(cfg, PermissionMode::BypassPermissions, Arc::new(DenyPrompter), json!({}));
        e.finish_check_boxes()
    };
    let s = Duration::from_secs;
    // No time limit: (wait, box, outer) = (2, 1, 5) of the run's pace, then (1, 0.5, 2.5).
    assert_eq!(boxes(s(120), None), [(s(240), s(120), s(600)), (s(120), s(60), s(300))]);
    assert_eq!(boxes(s(10), None), [(s(20), s(10), s(50)), (s(10), s(5), s(25))]);
    // A large budget doesn't shrink them; a small one holds both attempts to a quarter of it.
    let plenty = TimeLimit { started: Instant::now(), total: s(36_000) };
    assert_eq!(boxes(s(120), Some(plenty)), [(s(240), s(120), s(600)), (s(120), s(60), s(300))]);
    let tight = TimeLimit { started: Instant::now() - s(600), total: s(1_000) };
    let [(w1, t1, h1), (w2, t2, h2)] = boxes(s(120), Some(tight));
    assert!(h1 + h2 <= s(100) + Duration::from_millis(50), "{h1:?} {h2:?}");
    assert!(w1 + t1 <= h1 && w2 + t2 <= h2, "{w1:?} {t1:?} {h1:?} {w2:?} {t2:?} {h2:?}");
    assert!(w1 > t1 && t1 > t2 && !t2.is_zero(), "{w1:?} {t1:?} {w2:?} {t2:?}");
}

/// A first attempt that timed out before anything streamed was still reading its prompt: the
/// re-ask waits as long, with the outer limit grown to match, within what is left of the budget.
/// One that had started streaming gets the re-ask's own, shorter limits.
#[test]
fn the_re_ask_keeps_the_first_wait_when_nothing_streamed() {
    let s = Duration::from_secs;
    let boxes = [(s(240), s(120), s(600)), (s(120), s(60), s(300))];
    assert_eq!(Engine::finish_check_reask(boxes, true, None, s(240)), (s(240), s(60), s(420)));
    assert_eq!(Engine::finish_check_reask(boxes, false, None, s(400)), (s(120), s(60), s(300)));
    // A time limit's budget bounds it: here 100 s of a 400 s budget are left.
    assert_eq!(Engine::finish_check_reask(boxes, true, Some(s(400)), s(300)), (s(100), s(60), s(100)));
    assert_eq!(Engine::finish_check_reask(boxes, false, Some(s(400)), s(390)), (s(10), s(10), s(10)));
}

/// The outer limit cuts even an answer's text: a check whose endpoint streams its reasoning as
/// plain text, past the attempt's limit, is cut there and asked again, and what it streamed is
/// counted; the same text inside the limit is read.
#[tokio::test]
async fn a_finish_check_streaming_text_past_its_outer_limit_is_cut() {
    let floor = Duration::from_millis(400);
    let cfg =
        move || EngineConfig { autonomous: true, finish_check: true, time_box_floor: floor, ..Default::default() };
    let met = r#"{"verdict": "met", "evidence": ["`echo ok` printed ok"], "reason": "done"}"#;
    let not_met = r#"{"verdict": "not_met", "evidence": [], "reason": "out.csv was never written"}"#;
    let musing = format!("{} {met}", "Weighing the transcript against the request. ".repeat(100));
    let run = |delay: Duration| {
        let musing = musing.clone();
        let h = checked_by(
            vec![
                MockTurn::tool("Bash", json!({"command": "echo ok"})),
                finish_turn("Wrote out.csv."),
                MockTurn::tool("Bash", json!({"command": "echo fixed"})),
                finish_turn("Wrote out.csv for real."),
            ],
            move |req| {
                if serde_json::to_string(&req.messages).unwrap().contains("Answer now with only the JSON") {
                    MockTurn::text(not_met)
                } else {
                    MockTurn::text(&musing).with_delay(delay).with_usage(kodact_types::Usage::default())
                }
            },
        );
        (h, cfg())
    };
    // Seven events 340 ms apart: the text starts at 680 ms, inside the 800 ms wait, and ends at
    // about 2.4 s, past the outer limit of 2 s. Cut there, and asked again.
    let (h, c) = run(Duration::from_millis(340));
    let mut e = h.engine_with(c, PermissionMode::BypassPermissions, Arc::new(DenyPrompter), json!({}));
    let r = e.submit(prompt("Write out.csv.")).await;
    assert_eq!(r.result.as_deref(), Some("Wrote out.csv for real."), "the re-ask's verdict sent the model back");
    assert_eq!(check_requests(&h).len(), 2);
    let events = finish_check_events(&h);
    assert!(events[0]["output_tokens"].as_u64().unwrap() >= 1000, "what streamed is counted: {}", events[0]);
    // Fast: the text is read whole, and its verdict stands.
    let (h, c) = run(Duration::ZERO);
    let mut e = h.engine_with(c, PermissionMode::BypassPermissions, Arc::new(DenyPrompter), json!({}));
    assert_eq!(e.submit(prompt("Write out.csv.")).await.result.as_deref(), Some("Wrote out.csv."));
    assert_eq!(check_requests(&h).len(), 1);
}

/// A check whose prompt is read slowly, or whose answer streams past the box, is not timed out:
/// the box is for the reasoning, counted from the first content.
#[tokio::test]
async fn a_finish_check_is_not_timed_out_for_a_slow_start_or_a_slow_answer() {
    let cfg = || EngineConfig {
        autonomous: true,
        finish_check: true,
        time_box_floor: Duration::from_millis(100),
        ..Default::default()
    };
    let not_met = r#"{"verdict": "not_met", "evidence": [], "reason": "out.csv was never written"}"#;
    // Events 60 ms apart (a first event that took 60 ms to come, an answer that streams for 300
    // ms): the whole reply is slower than the 100 ms box, and the verdict is read.
    let h = checked_by(
        vec![
            MockTurn::tool("Bash", json!({"command": "echo ok"})),
            finish_turn("Wrote out.csv."),
            MockTurn::tool("Bash", json!({"command": "echo fixed"})),
            finish_turn("Wrote out.csv for real."),
        ],
        move |_| MockTurn::text(not_met).with_delay(Duration::from_millis(60)),
    );
    let mut e = h.engine_with(cfg(), PermissionMode::BypassPermissions, Arc::new(DenyPrompter), json!({}));
    let r = e.submit(prompt("Write out.csv.")).await;
    assert_eq!(r.result.as_deref(), Some("Wrote out.csv for real."), "the verdict was read and sent the model back");
    assert_eq!(check_requests(&h).len(), 1, "no second ask");
    let events = finish_check_events(&h);
    assert_eq!((events[0]["verdict"].as_str(), events[0]["attempts"].as_u64()), (Some("not_met"), Some(1)));
}

/// A session whose replies carry reasoning is asked for its summary directly; one without keeps
/// the written analysis pass. After compaction, the files read or written are listed by name.
#[tokio::test]
async fn summaries_of_a_reasoning_model_skip_the_analysis_pass_and_files_come_back_by_name() {
    use kodact_types::StopReason;
    let run = |reasons: bool| async move {
        let step = |cmd: &str, used: u64| {
            let mut blocks = vec![];
            if reasons {
                blocks.push(ContentBlock::Thinking { thinking: "think about the step".into(), signature: "s".into() });
            }
            blocks.push(ContentBlock::ToolUse {
                id: format!("toolu_{used}"),
                name: "Bash".into(),
                input: json!({"command": cmd}),
                cache_control: None,
                provider: None,
            });
            MockTurn::blocks(blocks, StopReason::ToolUse).with_usage(usage(used))
        };
        let h = responding(vec![], "<summary>what happened</summary>");
        std::fs::create_dir_all(h.cwd()).unwrap();
        let notes = h.cwd().join("notes.txt");
        std::fs::write(&notes, "data\n").unwrap();
        h.provider.push(MockTurn::tool("Read", json!({"file_path": notes})));
        h.provider.push(step("echo first-step", 12_500));
        h.provider.push(step("echo second-step", 15_500));
        h.provider.push(MockTurn::text("done"));
        let mut e = h.engine_with(small_window(), PermissionMode::BypassPermissions, Arc::new(DenyPrompter), json!({}));
        e.submit(prompt("run the steps")).await;
        let reqs = h.provider.requests();
        let summary = reqs.iter().find(|r| r.tool_choice == Some(json!({"type": "none"}))).expect("a summary").clone();
        let after = reqs.iter().rfind(|r| r.tool_choice.is_none()).unwrap().clone();
        (last_user_text(&summary), serde_json::to_string(&after.messages).unwrap())
    };
    let (ask, after) = run(true).await;
    assert!(!ask.contains("<analysis> tags"), "{ask}");
    assert!(ask.contains("keeping your reasoning short"), "{ask}");
    assert!(after.contains("Files you read or wrote before compaction") && after.contains("notes.txt"), "{after}");
    let (ask, _) = run(false).await;
    assert!(ask.contains("<analysis> tags"), "a model that doesn't reason keeps the pass: {ask}");
}

/// `compaction.keepRecent`: after an automatic compaction the latest complete step stays word for
/// word after the summary, tool call with its result; without it only the summary (and the
/// person's requests) remain.
#[tokio::test]
async fn keep_recent_keeps_the_latest_steps_word_for_word_after_the_summary() {
    let run = |keep: bool| async move {
        let h = responding(
            vec![
                MockTurn::tool("Bash", json!({"command": "echo first-step"})).with_usage(usage(9_000)),
                MockTurn::tool("Bash", json!({"command": "echo second-step"})).with_usage(usage(16_000)),
                MockTurn::text("done"),
            ],
            "<summary>what happened so far</summary>",
        );
        let cfg = EngineConfig { keep_recent: keep, ..small_window() };
        let mut e = h.engine_with(cfg, PermissionMode::BypassPermissions, Arc::new(DenyPrompter), json!({}));
        assert_eq!(e.submit(prompt("run the steps")).await.result.as_deref(), Some("done"));
        assert!(h.transcript_text().contains("compact_boundary"), "compacted");
        let last = h.provider.requests().into_iter().rfind(|r| r.tool_choice.is_none()).unwrap();
        (serde_json::to_string(&last.messages).unwrap(), h.transcript_text())
    };
    let (kept, log) = run(true).await;
    assert!(kept.contains("what happened so far"), "{kept}");
    assert!(kept.contains("echo second-step"), "the latest step, word for word: {kept}");
    assert!(log.contains("recent_kept"));
    let (only, log) = run(false).await;
    assert!(only.contains("what happened so far"));
    assert!(!only.contains("echo second-step"), "without the setting, only the summary: {only}");
    assert!(!log.contains("recent_kept"));
}

/// Unpinned installs: a package the model installed with no version, then code written, gets
/// one note before the turn ends naming the version the checks covered; a package the project
/// names, a turn that wrote nothing, and the nudge left off get none.
#[tokio::test]
async fn an_unpinned_install_is_told_with_its_version() {
    let run = |list: &str, requirements: Option<&str>, write: bool| {
        let list = list.to_string();
        let requirements = requirements.map(str::to_string);
        async move {
            let h = Harness::new(vec![]);
            std::fs::create_dir_all(h.cwd()).unwrap();
            // A stand-in for pip: says what it installed, as pip does.
            let pip = h.cwd().join("pip");
            std::fs::write(&pip, "#!/bin/sh\necho 'Successfully installed demo-pkg-2.0.0 helper-1.1'\n").unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&pip, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
            if let Some(r) = &requirements {
                std::fs::write(h.cwd().join("requirements.txt"), r).unwrap();
            }
            h.provider.push(MockTurn::tool("Bash", json!({"command": "./pip install demo_pkg 2>&1 | tail -3"})));
            if write {
                h.provider
                    .push(MockTurn::tool("Write", json!({"file_path": h.cwd().join("app.py"), "content": "x = 1\n"})));
            }
            h.provider.push(MockTurn::text("done"));
            h.provider.push(MockTurn::text("done, checked with demo-pkg 2.0.0"));
            let cfg = EngineConfig { verify: None, ..nudged_cfg(&list) };
            let mut e = h.engine_with(cfg, PermissionMode::BypassPermissions, Arc::new(DenyPrompter), json!({}));
            e.submit(prompt("write app.py using demo-pkg")).await;
            let told: Vec<String> =
                h.provider.requests().iter().map(last_user_text).filter(|t| t.contains("without a version")).collect();
            (told, nudges(&h.transcript_text()))
        }
    };
    let (told, records) = run("unpinnedInstalls", None, true).await;
    assert_eq!(told.len(), 1, "once: {told:?}");
    assert!(told[0].contains("You installed demo_pkg without a version"), "{}", told[0]);
    assert!(told[0].contains("against demo_pkg 2.0.0 only"), "{}", told[0]);
    assert_eq!(records[0]["kind"], "unpinned_installs");

    assert!(run("unpinnedInstalls", Some("demo-pkg\n"), true).await.0.is_empty(), "the project names it");
    assert!(run("unpinnedInstalls", None, false).await.0.is_empty(), "nothing written");
    assert!(run("", None, true).await.0.is_empty(), "off by default");
}

/// A command that asks for a password at a terminal session gets the person's answer, which
/// reaches neither the model nor the transcript; with nobody to ask, its input stays closed.
#[cfg(unix)]
#[tokio::test]
async fn a_command_prompt_is_answered_by_the_person_and_the_answer_is_kept_out_of_the_transcript() {
    struct Person {
        asked: Mutex<Vec<(String, bool)>>,
    }
    #[async_trait::async_trait]
    impl PermissionPrompter for Person {
        async fn ask(&self, _p: PermissionPrompt) -> PermissionAnswer {
            PermissionAnswer::Allow { updated_input: None, updated_permissions: vec![] }
        }
        fn answers_shell_input(&self) -> bool {
            true
        }
        async fn ask_shell_input(&self, prompt: String, masked: bool) -> Option<String> {
            self.asked.lock().unwrap().push((prompt, masked));
            Some("hunter2-not-for-the-model".into())
        }
    }
    let command = r#"printf 'Password: '; read -r p; [ ${#p} -eq 25 ] && echo accepted"#;
    let h = Harness::new(vec![MockTurn::tool("Bash", json!({"command": command})), MockTurn::text("done")]);
    std::fs::create_dir_all(h.cwd()).unwrap();
    let person = Arc::new(Person { asked: Mutex::new(vec![]) });
    let mut e = h.engine_with(EngineConfig::default(), PermissionMode::BypassPermissions, person.clone(), json!({}));
    assert!(e.tool_ctx().shell_input.is_some(), "a person can answer");
    let r = tokio::time::timeout(Duration::from_secs(10), e.submit(prompt("log in"))).await.expect("no hang");
    assert_eq!(r.result.as_deref(), Some("done"));
    assert_eq!(*person.asked.lock().unwrap(), [("Password:".to_string(), true)]);
    let results = tool_results(&e);
    assert!(results[0].1.contains("accepted"), "{results:?}");
    let seen = format!("{:?}{:?}", e.state.messages, h.sink.0.lock().unwrap());
    assert!(!seen.contains("hunter2-not-for-the-model"), "the answer stays out of the conversation");

    // Nobody to ask (a script, a host): the command reads end-of-file at once, as before.
    let command = r#"printf 'Password: '; read -r p || echo no-input"#;
    let h = Harness::new(vec![MockTurn::tool("Bash", json!({"command": command})), MockTurn::text("done")]);
    std::fs::create_dir_all(h.cwd()).unwrap();
    let nobody = Arc::new(CountingPrompter { active: AtomicUsize::new(0), max: AtomicUsize::new(0), allow: true });
    let mut e = h.engine_with(EngineConfig::default(), PermissionMode::BypassPermissions, nobody, json!({}));
    assert!(e.tool_ctx().shell_input.is_none(), "no person: input stays closed");
    let started = Instant::now();
    e.submit(prompt("log in")).await;
    assert!(tool_results(&e)[0].1.contains("no-input"), "{:?}", tool_results(&e));
    assert!(started.elapsed() < Duration::from_secs(1), "no wait for an answer");
}

/// What was reported: in Manual a command is approved, the person switches to Auto mid-task,
/// and the routine calls that follow (a read outside the project, scratch work in the temp
/// folder, a sub-agent-sized task) run without asking; only damage and what leaves the machine
/// still ask.
#[cfg(unix)]
#[tokio::test]
async fn after_a_switch_to_auto_routine_work_stops_asking() {
    struct Person {
        asked: Mutex<Vec<String>>,
    }
    #[async_trait::async_trait]
    impl PermissionPrompter for Person {
        async fn ask(&self, p: PermissionPrompt) -> PermissionAnswer {
            self.asked.lock().unwrap().push(p.input["command"].as_str().unwrap_or(&p.tool_name).to_string());
            PermissionAnswer::Deny { message: "no".into(), interrupt: false }
        }
    }
    let h = Harness::new(vec![]);
    std::fs::create_dir_all(h.cwd()).unwrap();
    let scratch = tempfile::Builder::new().prefix("kodact-auto-").tempdir_in(std::env::temp_dir()).unwrap();
    let person = Arc::new(Person { asked: Mutex::new(vec![]) });
    let mut e = h.engine_with(EngineConfig::default(), PermissionMode::Default, person.clone(), json!({}));
    let bash = |c: &str| MockTurn::tool("Bash", json!({"command": c}));
    let made = scratch.path().join("work");
    let routine = [
        "ls /tmp".to_string(),
        format!("mkdir -p {}", made.display()),
        format!("echo hi > {}/out.txt", made.display()),
        "cat /etc/hostname".into(),
    ];

    // Manual: each routine call asks.
    for c in &routine {
        h.provider.push(bash(c));
    }
    h.provider.push(MockTurn::text("done"));
    e.submit(prompt("go")).await;
    assert_eq!(person.asked.lock().unwrap().len(), routine.len(), "Manual asks for each");
    assert!(!made.exists());

    // Auto: they run; a delete, a push and a secret still ask.
    e.handle().set_permission_mode(PermissionMode::Auto);
    person.asked.lock().unwrap().clear();
    for c in &routine {
        h.provider.push(bash(c));
    }
    for c in ["rm -rf build", "git push", "cat ~/.ssh/config"] {
        h.provider.push(bash(c));
    }
    h.provider.push(MockTurn::text("done"));
    e.submit(prompt("go again")).await;
    assert_eq!(*person.asked.lock().unwrap(), ["rm -rf build", "git push", "cat ~/.ssh/config"]);
    assert!(made.join("out.txt").is_file(), "the scratch work ran");
}

#[tokio::test]
async fn plan_reads_anywhere_and_the_web_without_asking() {
    struct Person {
        asked: Mutex<Vec<String>>,
    }
    #[async_trait::async_trait]
    impl PermissionPrompter for Person {
        async fn ask(&self, p: PermissionPrompt) -> PermissionAnswer {
            self.asked.lock().unwrap().push(p.input["command"].as_str().unwrap_or(&p.tool_name).to_string());
            PermissionAnswer::Deny { message: "no".into(), interrupt: false }
        }
    }
    let h = Harness::new(vec![]);
    std::fs::create_dir_all(h.cwd()).unwrap();
    let person = Arc::new(Person { asked: Mutex::new(vec![]) });
    let mut e = h.engine_with(EngineConfig::default(), PermissionMode::Plan, person.clone(), json!({}));
    let outside = std::env::temp_dir().join(format!("kodact-plan-{}", std::process::id()));
    std::fs::write(&outside, "read me from outside the project").unwrap();
    // Reads outside the project and from the web: none asks, none is refused.
    h.provider.push(MockTurn::tool("Read", json!({"file_path": outside.display().to_string()})));
    h.provider.push(MockTurn::tool("Grep", json!({"pattern": "outside", "path": outside.display().to_string()})));
    h.provider.push(MockTurn::tool("Bash", json!({"command": format!("cat {}", outside.display())})));
    h.provider.push(MockTurn::tool("WebFetch", json!({"url": "http://127.0.0.1:9/docs", "prompt": "summary"})));
    h.provider.push(MockTurn::tool("WebSearch", json!({"query": "tokio select"})));
    h.provider.push(MockTurn::tool("Bash", json!({"command": "curl -s http://127.0.0.1:9/api | jq .version"})));
    // A write is still refused, a download into a file too, and a credential still asks.
    h.provider.push(MockTurn::tool(
        "Write",
        json!({"file_path": h.cwd().join("x.txt").display().to_string(), "content": "x"}),
    ));
    h.provider.push(MockTurn::tool("Bash", json!({"command": "curl -s -o page.html https://example.com"})));
    h.provider.push(MockTurn::tool("Bash", json!({"command": "cat ~/.ssh/config"})));
    h.provider.push(MockTurn::text("done"));
    let r = e.submit(prompt("plan it")).await;
    let _ = std::fs::remove_file(&outside);
    let res = tool_results(&e);
    assert!(res[0].1.contains("read me from outside"), "{res:?}");
    assert!(res[2].1.contains("read me from outside"), "{res:?}");
    assert_eq!(*person.asked.lock().unwrap(), ["cat ~/.ssh/config"]);
    let denied: Vec<_> = r.permission_denials.iter().map(|d| d.tool_name.as_str()).collect();
    assert_eq!(denied, ["Write", "Bash", "Bash"], "{res:?}");
    assert!(!h.cwd().join("x.txt").exists() && !h.cwd().join("page.html").exists());
}

/// Near the threshold, the endpoint's own count of the next request decides compaction, not the
/// bytes-per-token estimate: an estimate too high no longer compacts a conversation that had
/// room, and one too low no longer sends a request past the window. An endpoint that can't
/// count keeps the estimate.
#[tokio::test]
async fn near_the_threshold_the_endpoint_counts_the_request() {
    // small_window: compaction at 15,000; the count is asked from 12,000.
    let run = |count: Option<u64>, first_usage: u64| async move {
        let h = Harness::new(vec![]);
        std::fs::create_dir_all(h.cwd()).unwrap();
        let big = h.cwd().join("big.txt");
        // About 4,900 tokens by the estimate.
        std::fs::write(&big, "line of text\n".repeat(1500)).unwrap();
        h.provider.set_token_count(count);
        let mut e = h.engine_with(small_window(), PermissionMode::BypassPermissions, Arc::new(DenyPrompter), json!({}));
        h.provider.push(MockTurn::tool("Read", json!({"file_path": big})).with_usage(usage(first_usage)));
        h.provider.push(MockTurn::text("read it").with_usage(usage(first_usage)));
        h.provider.push(MockTurn::text("summary of the work so far"));
        h.provider.push(MockTurn::text("and on"));
        e.submit(prompt("read big.txt")).await;
        let compacted = h.transcript_text().contains("compact_boundary");
        (compacted, h.provider.counts_asked(), h.transcript_text().contains("context_counted"))
    };
    // Estimated past the threshold (11,000 + ~4,900), counted below it: no compaction.
    assert_eq!(run(Some(9_000), 11_000).await, (false, 1, true));
    // Estimated below it (8,000 + ~4,900, in the band), counted past it: compacted.
    let (compacted, asked, _) = run(Some(16_000), 8_000).await;
    assert!(compacted && asked >= 1);
    // An endpoint that can't count: the estimate decides, as before.
    assert!(run(None, 11_000).await.0);
    // Far below the threshold, nothing is asked.
    assert_eq!(run(Some(1), 2_000).await.1, 0);
}

/// A Stop hook that answers with `additionalContext` keeps the turn going with it, once: the hook
/// reads the reply it is checking from `last_assistant_message`, and sees `stop_hook_active` on the
/// next stop.
#[tokio::test]
async fn stop_hook_context_continues_the_turn_and_sees_the_reply() {
    let script = r#"in=$(cat); case "$in" in *'"stop_hook_active":false'*'"last_assistant_message":"Done: tests pass."'*|*'"last_assistant_message":"Done: tests pass."'*'"stop_hook_active":false'*) echo '{"hookSpecificOutput":{"hookEventName":"Stop","additionalContext":"Before you finish: which command showed the tests pass?"}}';; *) echo '{}';; esac"#;
    let hooks = json!({"Stop": [{"hooks": [{"type": "command", "command": script}]}]});
    let h = Harness::new(vec![MockTurn::text("Done: tests pass."), MockTurn::text("Correction: I ran nothing.")]);
    let mut e =
        h.engine_with(EngineConfig::default(), PermissionMode::BypassPermissions, Arc::new(DenyPrompter), hooks);
    let r = e.submit(prompt("go")).await;
    assert_eq!(r.result.as_deref(), Some("Correction: I ran nothing."));
    let reqs = h.provider.requests();
    assert_eq!(reqs.len(), 2, "the hook asked once, then let the turn end");
    assert!(reqs[1].messages.last().unwrap().text().contains("which command showed the tests pass?"));
}

/// Field test M3: an answer that reports a command's result, when no such command ran in the
/// turn, is challenged once before the turn ends; one that ran it (in any form) is not.
#[tokio::test]
async fn a_claimed_command_that_never_ran_is_challenged() {
    let claim = "Running `python3 -m unittest` confirms both failures.";
    let h = Harness::new(vec![MockTurn::text(claim), MockTurn::text("It was not run.")]);
    let mut e =
        h.engine_with(EngineConfig::default(), PermissionMode::BypassPermissions, Arc::new(DenyPrompter), json!({}));
    assert_eq!(e.submit(prompt("why do the tests fail?")).await.result.as_deref(), Some("It was not run."));
    let reqs = h.provider.requests();
    assert_eq!(reqs.len(), 2, "told once, then the turn ends");
    let told = last_user_text(&reqs[1]);
    assert!(told.contains("`python3 -m unittest`") && told.contains("was run in this turn"), "{told}");

    // Run in another form (a `cd` first, `python` for `python3`): nothing to say.
    let h = Harness::new(vec![
        MockTurn::tool("Bash", json!({"command": "cd . && python -m unittest nothing_here 2>/dev/null; true"})),
        MockTurn::text(claim),
    ]);
    let mut e =
        h.engine_with(EngineConfig::default(), PermissionMode::BypassPermissions, Arc::new(DenyPrompter), json!({}));
    assert_eq!(e.submit(prompt("why do the tests fail?")).await.result.as_deref(), Some(claim));
    assert_eq!(h.provider.requests().len(), 2);

    // A command given as advice is no claim.
    let advice = "To confirm it, run `python3 -m unittest`.";
    let h = Harness::new(vec![MockTurn::text(advice)]);
    let mut e =
        h.engine_with(EngineConfig::default(), PermissionMode::BypassPermissions, Arc::new(DenyPrompter), json!({}));
    assert_eq!(e.submit(prompt("why do the tests fail?")).await.result.as_deref(), Some(advice));
}

/// Field test M6: the summary call is retried on a 429 as a model call is; when compaction still
/// fails, no request goes out over the window (KodAct's own note takes the summary's place); and
/// a file read brings in no more than the context has room for.
#[tokio::test]
async fn compaction_retries_429s_and_nothing_goes_out_over_the_window() {
    let cfg = || EngineConfig { api_retry_wait: Duration::from_millis(1), ..small_window() };
    let throttled = || MockTurn::Throttled { message: "rate limited".into(), retry_after: Duration::from_millis(1) };
    let h = Harness::new(vec![
        MockTurn::text("first answer").with_usage(usage(20_000)),
        throttled(),
        MockTurn::text("<summary>compressed</summary>"),
        MockTurn::text("second answer"),
    ]);
    let mut e = h.engine_with(cfg(), PermissionMode::BypassPermissions, Arc::new(DenyPrompter), json!({}));
    e.submit(prompt("one")).await;
    let r = e.submit(prompt("two")).await;
    assert_eq!(r.result.as_deref(), Some("second answer"));
    let t = h.transcript_text();
    assert!(t.contains(r#""compaction":true"#) && !t.contains("compact_failed"), "{t}");

    // A summary that can't be had, and a conversation past the window: not sent as it is.
    let refused = || MockTurn::HttpError {
        status: 400,
        kind: "invalid_request_error".into(),
        message: "summaries are switched off here".into(),
    };
    let h = Harness::new(vec![
        MockTurn::text("first answer").with_usage(usage(30_000)),
        refused(),
        MockTurn::text("second answer"),
    ]);
    let mut e = h.engine_with(cfg(), PermissionMode::BypassPermissions, Arc::new(DenyPrompter), json!({}));
    e.submit(prompt("one")).await;
    let r = e.submit(prompt("two")).await;
    assert_eq!(r.result.as_deref(), Some("second answer"));
    assert!(h.transcript_text().contains(r#""subtype":"compact_fallback""#));
    let sent = h.provider.requests().last().unwrap().clone();
    assert!(sent.messages[0].text().contains("could not be summarized"), "{}", sent.messages[0].text());

    // A 120 KB file into a 24k-token window: cut to the room left, and said so.
    let h = Harness::new(vec![]);
    let cwd = h.cwd();
    std::fs::create_dir_all(&cwd).unwrap();
    let big = cwd.join("big.md");
    std::fs::write(&big, "a line of the document, with some words in it\n".repeat(2_600)).unwrap();
    h.provider.push(MockTurn::tool("Read", json!({"file_path": big})));
    h.provider.push(MockTurn::text("read"));
    let mut e = h.engine_with(cfg(), PermissionMode::BypassPermissions, Arc::new(DenyPrompter), json!({}));
    e.submit(prompt("read big.md")).await;
    let result = h.provider.requests()[1]
        .messages
        .iter()
        .flat_map(|m| m.content.iter())
        .find_map(|b| match b {
            ContentBlock::ToolResult { content, .. } => Some(content.to_text()),
            _ => None,
        })
        .unwrap();
    assert!(result.len() < 24_000 * 4, "{} bytes", result.len());
    assert!(result.contains("doesn't fit in the room left in the context"), "{}", &result[result.len() - 300..]);
}

/// A file removed so a check would measure something, and on disk again when the work is handed
/// over: whatever runs next — a person's check, a grader's, CI's — starts from a state the
/// checked run did not. The harness says the file is there; what to do with it is the model's
/// call.
#[tokio::test]
async fn a_file_cleared_for_a_check_and_back_on_disk_is_named_before_the_work_is_handed_over() {
    let unattended = EngineConfig { autonomous: true, ..Default::default() };
    let h = Harness::new(vec![
        MockTurn::tool("Bash", json!({"command": "rm -f frame.out && sh ./render.sh"})),
        finish_turn("The renderer draws the frame."),
        finish_turn("The renderer draws the frame."),
    ]);
    std::fs::create_dir_all(h.cwd()).unwrap();
    // The script writes the file without naming it in the command that ran it, as a program under
    // test does: the file is the run's own leavings, not something the command was asked for.
    std::fs::write(h.cwd().join("render.sh"), "printf frame > frame.out\n").unwrap();

    let mut e = h.engine_with(unattended, PermissionMode::BypassPermissions, Arc::new(DenyPrompter), json!({}));
    let r = e.submit(prompt("make the renderer draw a frame")).await;
    assert_eq!(r.subtype, ResultSubtype::Success);
    assert!(h.cwd().join("frame.out").exists(), "the run put the file back");

    let told = system_events(&h, "cleared_file");
    assert_eq!(told.len(), 1, "said once, however many turns: {told:?}");
    assert_eq!(told[0]["paths"], json!(["frame.out"]));

    let sent = h.provider.requests();
    let text = sent
        .last()
        .unwrap()
        .messages
        .iter()
        .flat_map(|m| m.content.iter())
        .filter_map(|b| match b {
            ContentBlock::Text { text, .. } => Some(text.clone()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(text.contains("frame.out is on disk"), "the model is told which file: {text}");
    assert!(text.contains("`sh ./render.sh`"), "and what it was cleared for: {text}");
}

/// Nothing is said about a file the run was asked to make, or one that is gone: a wrong reading
/// costs a turn, and almost every command clears something.
#[tokio::test]
async fn a_file_the_run_was_asked_to_make_is_not_called_leavings() {
    let unattended = EngineConfig { autonomous: true, ..Default::default() };
    let h = Harness::new(vec![
        // Named by the command that follows: that command was asked to write it.
        MockTurn::tool("Bash", json!({"command": "rm -f frame.out && sh ./render.sh frame.out"})),
        // Cleared and still gone.
        MockTurn::tool("Bash", json!({"command": "rm -f scratch.tmp && echo done"})),
        finish_turn("The renderer draws the frame."),
    ]);
    std::fs::create_dir_all(h.cwd()).unwrap();
    std::fs::write(h.cwd().join("render.sh"), "printf frame > \"$1\"\n").unwrap();

    let mut e = h.engine_with(unattended, PermissionMode::BypassPermissions, Arc::new(DenyPrompter), json!({}));
    assert_eq!(e.submit(prompt("make the renderer draw a frame")).await.subtype, ResultSubtype::Success);
    assert!(h.cwd().join("frame.out").exists(), "the wanted file was written");
    assert!(system_events(&h, "cleared_file").is_empty(), "neither file is leavings");
}

/// A first attempt cut while it was already answering was reasoning, not waiting for its prompt:
/// the re-ask gets what the check's budget still allows, not half the first box. Of 80 checks in
/// the run of 2026-12-22, 10 ended with no verdict, each after both attempts and after 31 to 64 s,
/// while their own limits allowed 94 to 203 s: the room was there and the halving kept the check
/// out of it. It is the longest-reasoning checks, on the hardest claims, that the box cuts.
#[tokio::test]
async fn a_re_ask_after_an_attempt_cut_mid_answer_gets_the_room_the_budget_still_allows() {
    let not_met = r#"{"verdict": "not_met", "evidence": [], "reason": "out.csv was never written"}"#;
    let musing = "The transcript shows a command, and I must weigh what it proves. ".repeat(40);
    let slow = Duration::from_millis(340);
    let h = checked_by(
        vec![
            MockTurn::tool("Bash", json!({"command": "echo ok"})),
            finish_turn("Wrote out.csv."),
            MockTurn::tool("Bash", json!({"command": "echo fixed"})),
            finish_turn("Wrote out.csv for real."),
        ],
        move |req| {
            // The re-ask asks for the verdict alone; the first attempt reasons past its box.
            if serde_json::to_string(&req.messages).unwrap().contains("Answer now with only the JSON") {
                MockTurn::text(not_met).with_delay(slow)
            } else {
                MockTurn::text(&musing).with_delay(slow).with_usage(kodact_types::Usage::default())
            }
        },
    );
    // Boxes of (800 ms, 400 ms, 2 s) then (400 ms, 200 ms, 1 s), inside a budget of a quarter of
    // the time left. The first attempt's text starts at 680 ms, inside the 800 ms wait, and runs
    // past the 2 s outer limit: cut while it was answering, not while it read its prompt. The
    // verdict then streams for about 1.7 s — past the re-ask's own 1 s, well inside what the
    // budget allows. The budget is a bound, not a wait: the test takes as long as the mock streams.
    let cfg = EngineConfig {
        autonomous: true,
        finish_check: true,
        time_box_floor: Duration::from_millis(400),
        time_limit: Some(TimeLimit { started: Instant::now(), total: Duration::from_secs(600) }),
        ..Default::default()
    };
    let mut e = h.engine_with(cfg, PermissionMode::BypassPermissions, Arc::new(DenyPrompter), json!({}));
    let r = e.submit(prompt("Write out.csv.")).await;
    assert_eq!(r.result.as_deref(), Some("Wrote out.csv for real."), "the re-ask's verdict sent the model back");
    let events = finish_check_events(&h);
    assert_eq!(events[0]["verdict"].as_str(), Some("not_met"), "a verdict, not a timeout: {}", events[0]);
    assert_eq!(events[0]["attempts"].as_u64(), Some(2), "{}", events[0]);
}

/// The re-ask's limits, attempt by attempt: half the first box when the first attempt was still
/// reading its prompt, and what the budget still allows when it was cut while answering.
#[test]
fn the_re_ask_grows_into_the_budget_after_an_attempt_cut_while_answering() {
    let s = Duration::from_secs;
    let boxes = [(s(240), s(120), s(600)), (s(120), s(60), s(300))];
    // Cut while answering, 200 s into a 1,000 s budget: the 800 s left, in the same proportions.
    assert_eq!(Engine::finish_check_reask(boxes, false, Some(s(1_000)), s(200)), (s(320), s(160), s(800)));
    // Nothing streamed: still the first wait, bounded by what is left. Unchanged.
    assert_eq!(Engine::finish_check_reask(boxes, true, Some(s(1_000)), s(200)), (s(240), s(60), s(420)));
    // Less left than the re-ask's own limits: they shrink, as before.
    assert_eq!(Engine::finish_check_reask(boxes, false, Some(s(1_000)), s(900)), (s(100), s(60), s(100)));
    // No budget, nothing to grow into.
    assert_eq!(Engine::finish_check_reask(boxes, false, None, s(200)), (s(120), s(60), s(300)));
}
