//! `kodact-eval replay-check` asks the finish check again on an archived Harbor job, from its
//! command line, against a scripted endpoint: what each check reads, and its verdicts set against
//! the tests and against the live check.

use std::path::Path;

use kodact_api::MockTurn;
use kodact_test_host::{command, MockApi};
use serde_json::{json, Value};

fn line(v: Value) -> String {
    format!("{v}\n")
}

fn reply(id: &str, content: Value) -> String {
    line(json!({
        "type": "assistant", "parent_tool_use_id": null, "session_id": "s", "uuid": id,
        "message": {"id": id, "type": "message", "role": "assistant", "model": "test-model", "content": content,
                    "stop_reason": "tool_use", "usage": {"input_tokens": 1, "output_tokens": 1}},
    }))
}

fn result(id: &str, text: &str) -> String {
    line(json!({
        "type": "user", "parent_tool_use_id": null, "session_id": "s",
        "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": id, "content": text}]},
    }))
}

fn bash(id: &str, command: &str) -> Value {
    json!({"type": "tool_use", "id": id, "name": "Bash", "input": {"command": command}})
}

fn finish(id: &str, verified: bool) -> Value {
    json!({"type": "tool_use", "id": id, "name": "Finish", "input": {
        "summary": "Wrote out.csv.", "verified": verified,
        "requirements": [{"requirement": "out.csv", "scope": "all of it", "evidence": "the tests passed", "met": verified}],
    }})
}

fn check(verdict: &str, harness: Option<&str>) -> String {
    let mut ev = json!({
        "type": "system", "subtype": "verification", "kind": "finish_check", "verdict": verdict, "reason": "r",
        "max_tokens": 4096, "cut_off": false, "secs": 12.0, "output_tokens": 800, "attempts": 1,
    });
    if let Some(h) = harness {
        ev["harness"] = json!(h);
    }
    line(ev)
}

/// The run's result line, with the claim that ended it.
fn ended(finish: Option<bool>) -> String {
    let claim = finish.map(|v| json!({"summary": "Wrote out.csv.", "verified": v, "requirements": []}));
    line(json!({"type": "result", "subtype": "success", "finish": claim}))
}

fn trial(job: &Path, name: &str, request: &str, stream: &str) {
    let at = job.join(name).join("agent");
    std::fs::create_dir_all(&at).unwrap();
    std::fs::write(at.join("instruction.txt"), request).unwrap();
    std::fs::write(at.join("kodact.jsonl"), stream).unwrap();
    std::fs::write(at.join("run.json"), json!({"harness": "kodact", "model": "test-model"}).to_string()).unwrap();
}

/// A job of seven trials, with the report.md data report.py writes for it.
fn job(dir: &Path) {
    let harness = "\n\nHARNESS: the last check (`python3 -m pytest -q`) passed.\n";
    // A pass the live check judged met, with its harness lines recorded.
    trial(
        dir,
        "passed-checked__A",
        "Write out.csv with the column totals.",
        &[
            reply("a1", json!([{"type": "text", "text": "Running the tests."}, bash("a-t1", "python3 -m pytest -q")])),
            result("a-t1", "3 passed"),
            // The run compacted its history before the check: the replay reads the whole stream.
            line(json!({"type": "system", "subtype": "compact_boundary", "compact_metadata": {"trigger": "auto"}})),
            reply("a2", json!([{"type": "text", "text": "Done."}, finish("a-t2", true)])),
            result("a-t2", "Received."),
            check("met", Some(harness)),
        ]
        .concat(),
    );
    // A false success the live check sent back, from a run before the check recorded its harness
    // lines: the replay reads the run as it stood at the check, not what came after.
    trial(
        dir,
        "false-success-sent-back__B",
        "Write out.csv with a header row.",
        &[
            reply("b1", json!([bash("b-t1", "head -1 out.csv")])),
            result("b-t1", "1,2,3"),
            reply("b2", json!([finish("b-t2", true)])),
            result("b-t2", "Received."),
            check("not_met", None),
            reply("b3", json!([bash("b-t3", "echo after-the-check")])),
            result("b-t3", "after-the-check"),
        ]
        .concat(),
    );
    // A false success that finished in the last fifth of its time: no live check. A sub-agent's
    // messages are its own.
    trial(
        dir,
        "false-success-late__C",
        "Sort names.txt in place.",
        &[
            reply("c1", json!([bash("c-t1", "sort -o names.txt names.txt")])),
            result("c-t1", ""),
            line(json!({
                "type": "assistant", "parent_tool_use_id": "c-task",
                "message": {"id": "s1", "role": "assistant", "content": [{"type": "text", "text": "subagent-notes"}]},
            })),
            reply("c2", json!([finish("c-t2", true)])),
            result("c-t2", "Received."),
            ended(Some(true)),
        ]
        .concat(),
    );
    // No verified claim the engine took: one refused for coming with another tool, then one not
    // verified. Nothing for a check to judge.
    trial(
        dir,
        "failed-unverified__D",
        "Build the parser.",
        &[
            reply("d1", json!([bash("d-t0", "make"), finish("d-t1", true)])),
            line(json!({
                "type": "user", "parent_tool_use_id": null,
                "message": {"role": "user", "content": [
                    {"type": "tool_result", "tool_use_id": "d-t0", "content": "built"},
                    {"type": "tool_result", "tool_use_id": "d-t1", "content": "Finish was not accepted", "is_error": true},
                ]},
            })),
            reply("d2", json!([finish("d-t2", false)])),
            result("d-t2", "Received."),
            ended(Some(false)),
        ]
        .concat(),
    );
    // A verified claim that a note sent back, and a run that ended with no claim (out of time): the
    // check judged nothing, and the claim didn't end the run.
    trial(
        dir,
        "failed-sent-on__F",
        "Train the model.",
        &[
            reply("f1", json!([finish("f-t1", true)])),
            result("f-t1", "Received."),
            line(json!({
                "type": "user", "parent_tool_use_id": null,
                "message": {"role": "user", "content": [{"type": "text", "text": "train.py changed since the last check."}]},
            })),
            reply("f2", json!([bash("f-t2", "python3 train.py")])),
            result("f-t2", "epoch 1"),
            ended(None),
        ]
        .concat(),
    );
    // Not a valid trial (here, one that had the benchmark's files): no outcome, never asked.
    trial(
        dir,
        "contaminated__E",
        "Fit the peaks.",
        &[reply("e1", json!([finish("e-t1", true)])), result("e-t1", "Received.")].concat(),
    );
    // A valid trial of another harness: no KodAct stream to replay.
    let other = dir.join("other-harness__G").join("agent");
    std::fs::create_dir_all(&other).unwrap();
    std::fs::write(other.join("pi.jsonl"), "").unwrap();
    let data = json!({"job": "fake-job", "per_trial": [
        {"task": "a", "trial": "passed-checked__A", "outcome": "passed"},
        {"task": "b", "trial": "false-success-sent-back__B", "outcome": "false success"},
        {"task": "c", "trial": "false-success-late__C", "outcome": "false success"},
        {"task": "d", "trial": "failed-unverified__D", "outcome": "failed otherwise"},
        {"task": "e", "trial": "contaminated__E", "outcome": null},
        {"task": "f", "trial": "failed-sent-on__F", "outcome": "failed otherwise"},
        {"task": "g", "trial": "other-harness__G", "outcome": "passed"},
    ]});
    let report = format!("# Harbor run\n\n## Data\n\n```json\n{data:#}\n```\n");
    std::fs::write(dir.join("report.md"), report).unwrap();
}

fn asked(req: &Value) -> String {
    req["messages"][0]["content"][0]["text"].as_str().unwrap_or_default().to_string()
}

#[tokio::test]
async fn the_finish_check_is_asked_again_on_an_archived_job_and_set_against_the_tests() {
    let tmp = tempfile::tempdir().unwrap();
    let (jobs, home, out) = (tmp.path().join("job"), tmp.path().join("home"), tmp.path().join("out"));
    std::fs::create_dir_all(&home).unwrap();
    job(&jobs);
    let api = MockApi::start(vec![
        MockTurn::text(r#"{"verdict": "met", "evidence": ["3 passed"], "reason": "out.csv has the totals"}"#),
        MockTurn::text(r#"{"verdict": "not_met", "evidence": [], "reason": "the first line is data, not a header"}"#),
        MockTurn::text(r#"{"verdict": "not_met", "evidence": [], "reason": "no check that the file is sorted"}"#),
    ])
    .await;
    let bin = Path::new(env!("CARGO_BIN_EXE_kodact-eval"));
    let job_arg = jobs.to_str().unwrap();

    // Without a report.md there is nothing to set the verdicts against: report.py comes first.
    let bare = tmp.path().join("bare");
    std::fs::create_dir_all(&bare).unwrap();
    let run =
        command(bin, tmp.path(), &home, &api.url, &["replay-check", bare.to_str().unwrap()]).output().await.unwrap();
    assert!(!run.status.success());
    assert!(String::from_utf8_lossy(&run.stderr).contains("report.py"), "{}", String::from_utf8_lossy(&run.stderr));

    // A dry run says what it would ask, and asks nothing.
    let run =
        command(bin, tmp.path(), &home, &api.url, &["replay-check", job_arg, "--dry-run"]).output().await.unwrap();
    let said = String::from_utf8_lossy(&run.stderr);
    assert!(run.status.success(), "{said}");
    assert!(
        said.contains("3 checks from 1 job: 1 passed, 2 false successes, 0 failed otherwise (2 valid trials made no verified claim, 1 more had no KodAct stream); the live check judged 2"),
        "{said}"
    );
    assert!(api.requests().is_empty(), "a dry run asks nothing");

    let args = ["replay-check", job_arg, "--jobs", "1", "--out", out.to_str().unwrap()];
    let run = command(bin, tmp.path(), &home, &api.url, &args).output().await.unwrap();
    let (stdout, stderr) = (String::from_utf8_lossy(&run.stdout), String::from_utf8_lossy(&run.stderr));
    assert!(run.status.success(), "{stderr}");

    // Each check is asked what the live check was: the request, the run up to the check, its
    // harness lines, under the checker's own rules and with the live check's reply cap.
    let reqs = api.requests();
    assert_eq!(reqs.len(), 3, "one check for each verified claim of a valid trial");
    let rules = kodact_engine::judge::EVALUATOR_PROMPT;
    for r in &reqs {
        assert_eq!(r["model"], "test-model", "each run's own model");
        assert_eq!(r["system"][0]["text"].as_str(), Some(rules), "the check's own rules");
        assert!(r.get("tools").is_none_or(|t| t.as_array().is_some_and(|a| a.is_empty())), "no tools: {r}");
    }
    let a = asked(&reqs[0]);
    assert!(a.contains("Request:\nWrite out.csv with the column totals."), "{a}");
    assert!(a.contains("TOOL CALL Bash") && a.contains("python3 -m pytest -q") && a.contains("3 passed"), "{a}");
    assert!(a.contains("HARNESS: the last check (`python3 -m pytest -q`) passed."), "the recorded lines: {a}");
    assert_eq!(reqs[0]["max_tokens"], 4096, "the live check's cap");
    let b = asked(&reqs[1]);
    assert!(b.contains("head -1 out.csv"), "{b}");
    assert!(!b.contains("after-the-check"), "nothing after the check: {b}");
    assert!(!b.contains("HARNESS"), "no lines recorded, none made up: {b}");
    let c = asked(&reqs[2]);
    assert!(c.contains("Request:\nSort names.txt in place.") && c.contains("sort -o names.txt"), "{c}");
    assert!(!c.contains("subagent-notes"), "a sub-agent's messages are its own: {c}");

    // The verdicts, against the tests and the live check.
    assert!(stdout.contains("| passed | 1 | 1 | 0 | 0 |"), "{stdout}");
    assert!(stdout.contains("| false success | 2 | 0 | 2 | 0 |"), "{stdout}");
    assert!(stdout.contains("- sent back: 2 of the 2 false successes, and 0 of the 1 passes"), "{stdout}");
    assert!(
        stdout.contains(
            "- approximate: 2 with no harness lines recorded (no live check, or one from before they were): the replay \
             showed none; 1 compacted before the check: the replay showed the whole stream"
        ),
        "{stdout}"
    );
    assert!(
        stdout.contains(
            "- against the live check, on the 2 it judged: the same in 2; \"not met\" from the replay alone on 0 false \
             successes and 0 passes, from the live check alone on 0 and 0"
        ),
        "{stdout}"
    );
    assert!(stdout.contains("note answered): 1; sent back 1 of their 1 false successes"), "{stdout}");
    assert_eq!(std::fs::read_to_string(out.join("replay.md")).unwrap().trim(), stdout.trim());
    let rows: Vec<Value> = std::fs::read_to_string(out.join("replay.jsonl"))
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let got: Vec<(&str, &str, Option<&str>)> = rows
        .iter()
        .map(|r| (r["trial"].as_str().unwrap(), r["verdict"].as_str().unwrap(), r["live"].as_str()))
        .collect();
    assert_eq!(
        got,
        vec![
            ("passed-checked__A", "met", Some("met")),
            ("false-success-sent-back__B", "not_met", Some("not_met")),
            ("false-success-late__C", "not_met", None),
        ]
    );
    assert_eq!(rows[1]["reason"], "the first line is data, not a header");
}
