//! TaskCreate / TaskUpdate / TaskList / TaskGet: the task list one task at a time, for skills,
//! agents and hosts written for the reference CLI's task tools.
//!
//! They keep the same list TodoWrite does (`ToolContext::todos`), each task with TodoWrite's
//! `content` / `status` / `activeForm` plus an `id`, a `description`, an `owner` and the tasks it
//! blocks or is blocked by. So the sidebar, the task-list reminders and compaction read one list
//! whichever tools fill it. A session offers one of the two: see `taskTools` in the settings.

use serde_json::{json, Map, Value};

use crate::{Tool, ToolContext, ToolOutput};

/// The tool names, for the code that chooses between them and TodoWrite.
pub const TASK_TOOLS: [&str; 4] = ["TaskCreate", "TaskUpdate", "TaskList", "TaskGet"];

const STATUSES: [&str; 3] = ["pending", "in_progress", "completed"];

fn id_of(t: &Value) -> &str {
    t.get("id").and_then(Value::as_str).unwrap_or("")
}

fn str_of<'a>(t: &'a Value, k: &str) -> &'a str {
    t.get(k).and_then(Value::as_str).unwrap_or("")
}

fn ids(t: &Value, k: &str) -> Vec<String> {
    t.get(k).and_then(Value::as_array).into_iter().flatten().filter_map(|v| v.as_str().map(String::from)).collect()
}

/// `taskId` as the model sends it: "3", 3 or "#3".
fn task_id(input: &Value) -> String {
    match input.get("taskId") {
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::String(s)) => s.trim().trim_start_matches('#').to_string(),
        _ => String::new(),
    }
}

/// The task list after a change, for the caller (the engine records it, the sidebar shows it).
fn list_value(list: &[Value]) -> Value {
    Value::Array(list.to_vec())
}

/// Tasks that block `t` and are not completed yet.
fn open_blockers(list: &[Value], t: &Value) -> Vec<String> {
    ids(t, "blockedBy")
        .into_iter()
        .filter(|b| list.iter().any(|o| id_of(o) == b && str_of(o, "status") != "completed"))
        .collect()
}

pub struct TaskCreate;

#[async_trait::async_trait]
impl Tool for TaskCreate {
    fn name(&self) -> &str {
        "TaskCreate"
    }

    fn description(&self) -> String {
        "Add a task to this session's task list. Use it for work with three or more steps, or when the user \
         gives you several things to do; skip it for a single, simple step. `subject` is a short imperative \
         title (\"Run the tests\"), `description` says what done means, and `activeForm` is the present \
         continuous shown while it runs (\"Running the tests\"). New tasks start `pending`: set them \
         `in_progress` and `completed` with TaskUpdate as you go."
            .into()
    }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "subject": {"type": "string", "minLength": 1, "description": "A short imperative title"},
                "description": {"type": "string", "description": "What needs to be done, and what done means"},
                "activeForm": {"type": "string", "description": "Present continuous, shown while the task runs"},
                "metadata": {"type": "object", "description": "Any data to keep with the task"}
            },
            "required": ["subject", "description"],
            "additionalProperties": false
        })
    }

    fn is_read_only(&self, _input: &Value) -> bool {
        // Session state only, never files: no prompt.
        true
    }

    fn is_concurrency_safe(&self, _input: &Value) -> bool {
        false
    }

    fn validate(&self, input: &Value, _ctx: &ToolContext) -> Result<(), String> {
        crate::validate_required(&self.input_schema(), input)?;
        if str_of(input, "subject").trim().is_empty() {
            return Err("subject must not be empty".into());
        }
        Ok(())
    }

    async fn call(&self, input: Value, ctx: &ToolContext) -> ToolOutput {
        let mut list = ctx.todos.lock().unwrap();
        let next = list.iter().filter_map(|t| id_of(t).parse::<u64>().ok()).max().unwrap_or(0) + 1;
        let id = next.to_string();
        let subject = str_of(&input, "subject").trim().to_string();
        let active = match str_of(&input, "activeForm").trim() {
            "" => subject.clone(),
            a => a.to_string(),
        };
        let mut task = json!({
            "id": id,
            "content": subject,
            "description": str_of(&input, "description"),
            "status": "pending",
            "activeForm": active,
            "blocks": [],
            "blockedBy": [],
        });
        if let Some(m) = input.get("metadata").filter(|m| m.is_object()) {
            task["metadata"] = m.clone();
        }
        list.push(task);
        ToolOutput::text(format!("Task #{id} created successfully: {subject}"))
            .with_structured(json!({"task": {"id": id, "subject": subject}, "todos": list_value(&list)}))
    }
}

pub struct TaskUpdate;

#[async_trait::async_trait]
impl Tool for TaskUpdate {
    fn name(&self) -> &str {
        "TaskUpdate"
    }

    fn description(&self) -> String {
        "Change a task on the task list: its `status` (`pending`, `in_progress`, `completed`, or `deleted` to \
         drop it), `subject`, `description`, `activeForm` or `owner`, the tasks it blocks (`addBlocks`) or \
         waits for (`addBlockedBy`), and `metadata` (merged; a key set to null is removed). Set a task \
         `in_progress` before you start it and `completed` as soon as it is done, not in a batch at the end; \
         don't mark it completed while its tests fail or its work is partial."
            .into()
    }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "taskId": {"type": "string", "description": "The task's id, from TaskCreate or TaskList"},
                "status": {"type": "string", "enum": ["pending", "in_progress", "completed", "deleted"]},
                "subject": {"type": "string"},
                "description": {"type": "string"},
                "activeForm": {"type": "string"},
                "owner": {"type": "string", "description": "Who works on it, such as an agent's name"},
                "addBlocks": {"type": "array", "items": {"type": "string"}, "description": "Tasks that can't start until this one is done"},
                "addBlockedBy": {"type": "array", "items": {"type": "string"}, "description": "Tasks this one waits for"},
                "metadata": {"type": "object"}
            },
            "required": ["taskId"],
            "additionalProperties": false
        })
    }

    fn is_read_only(&self, _input: &Value) -> bool {
        true
    }

    fn is_concurrency_safe(&self, _input: &Value) -> bool {
        false
    }

    fn validate(&self, input: &Value, _ctx: &ToolContext) -> Result<(), String> {
        if task_id(input).is_empty() {
            return Err("taskId is required".into());
        }
        if let Some(s) = input.get("status").and_then(Value::as_str) {
            if !STATUSES.contains(&s) && s != "deleted" {
                return Err("status must be pending, in_progress, completed or deleted".into());
            }
        }
        Ok(())
    }

    async fn call(&self, input: Value, ctx: &ToolContext) -> ToolOutput {
        let id = task_id(&input);
        let mut list = ctx.todos.lock().unwrap();
        let Some(pos) = list.iter().position(|t| id_of(t) == id) else {
            return ToolOutput::error(format!("No task #{id}. TaskList shows the tasks there are."));
        };
        let mut changed: Vec<&str> = vec![];
        if input.get("status").and_then(Value::as_str) == Some("deleted") {
            list.remove(pos);
            for t in list.iter_mut() {
                for k in ["blocks", "blockedBy"] {
                    if let Some(a) = t.get_mut(k).and_then(Value::as_array_mut) {
                        a.retain(|v| v.as_str() != Some(id.as_str()));
                    }
                }
            }
            return ToolOutput::text(format!("Task #{id} deleted"))
                .with_structured(json!({"taskId": id, "deleted": true, "todos": list_value(&list)}));
        }
        // Links go both ways: A blocks B is B blocked by A.
        let mut links: Vec<(String, &str, String)> = vec![];
        for (key, other_key) in [("addBlocks", "blockedBy"), ("addBlockedBy", "blocks")] {
            for other in ids(&input, key) {
                let other = other.trim_start_matches('#').to_string();
                if other == id {
                    return ToolOutput::error(format!("Task #{id} can't block itself"));
                }
                if !list.iter().any(|t| id_of(t) == other) {
                    return ToolOutput::error(format!("No task #{other} to link to"));
                }
                links.push((other, other_key, id.clone()));
            }
        }
        {
            let t = &mut list[pos];
            for (field, key) in [
                ("status", "status"),
                ("subject", "content"),
                ("description", "description"),
                ("activeForm", "activeForm"),
                ("owner", "owner"),
            ] {
                if let Some(v) = input.get(field).and_then(Value::as_str) {
                    if t.get(key).and_then(Value::as_str) != Some(v) {
                        t[key] = json!(v);
                        changed.push(field);
                    }
                }
            }
            for (key, own_key) in [("addBlocks", "blocks"), ("addBlockedBy", "blockedBy")] {
                let add: Vec<String> =
                    ids(&input, key).into_iter().map(|s| s.trim_start_matches('#').to_string()).collect();
                if add.is_empty() {
                    continue;
                }
                let mut have = ids(t, own_key);
                for a in add {
                    if !have.contains(&a) {
                        have.push(a);
                    }
                }
                t[own_key] = json!(have);
                changed.push(key);
            }
            if let Some(Value::Object(m)) = input.get("metadata") {
                let mut meta = t.get("metadata").and_then(Value::as_object).cloned().unwrap_or_else(Map::new);
                for (k, v) in m {
                    if v.is_null() {
                        meta.remove(k);
                    } else {
                        meta.insert(k.clone(), v.clone());
                    }
                }
                t["metadata"] = Value::Object(meta);
                changed.push("metadata");
            }
        }
        for (other, key, me) in links {
            if let Some(t) = list.iter_mut().find(|t| id_of(t) == other) {
                let mut have = ids(t, key);
                if !have.contains(&me) {
                    have.push(me);
                }
                t[key] = json!(have);
            }
        }
        let mut text = if changed.is_empty() {
            format!("Task #{id}: nothing changed")
        } else {
            format!("Updated task #{id} {}", changed.join(", "))
        };
        let t = &list[pos];
        if str_of(t, "status") == "in_progress" {
            let waiting = open_blockers(&list, t);
            if !waiting.is_empty() {
                let ids: Vec<String> = waiting.iter().map(|w| format!("#{w}")).collect();
                text.push_str(&format!(". It is still blocked by {}, which aren't completed.", ids.join(", ")));
            }
        }
        ToolOutput::text(text)
            .with_structured(json!({"taskId": id, "updatedFields": changed, "todos": list_value(&list)}))
    }
}

pub struct TaskList;

#[async_trait::async_trait]
impl Tool for TaskList {
    fn name(&self) -> &str {
        "TaskList"
    }

    fn description(&self) -> String {
        "List the tasks on this session's task list: id, status, subject, owner, and the open tasks each one \
         waits for. Use it to pick the next task (pending, no owner, not blocked) or to check what is left \
         before saying the work is done."
            .into()
    }

    fn input_schema(&self) -> Value {
        json!({"type": "object", "properties": {}, "additionalProperties": false})
    }

    fn is_read_only(&self, _input: &Value) -> bool {
        true
    }

    async fn call(&self, _input: Value, ctx: &ToolContext) -> ToolOutput {
        let list = ctx.todos.lock().unwrap();
        if list.is_empty() {
            return ToolOutput::text("No tasks yet.").with_structured(json!({"tasks": []}));
        }
        let mut lines = vec![];
        let mut tasks = vec![];
        for (i, t) in list.iter().enumerate() {
            // A list TodoWrite wrote before has no ids: number it as shown.
            let id = match id_of(t) {
                "" => (i + 1).to_string(),
                id => id.to_string(),
            };
            let mut line = format!("#{id} [{}] {}", str_of(t, "status"), str_of(t, "content"));
            let owner = str_of(t, "owner");
            if !owner.is_empty() {
                line.push_str(&format!(" ({owner})"));
            }
            let waiting = open_blockers(&list, t);
            if !waiting.is_empty() {
                let ids: Vec<String> = waiting.iter().map(|w| format!("#{w}")).collect();
                line.push_str(&format!(" [blocked by {}]", ids.join(", ")));
            }
            lines.push(line);
            tasks.push(json!({"id": id, "subject": str_of(t, "content"), "status": str_of(t, "status"),
                "owner": (!owner.is_empty()).then_some(owner), "blockedBy": waiting}));
        }
        ToolOutput::text(lines.join("\n")).with_structured(json!({"tasks": tasks}))
    }
}

pub struct TaskGet;

#[async_trait::async_trait]
impl Tool for TaskGet {
    fn name(&self) -> &str {
        "TaskGet"
    }

    fn description(&self) -> String {
        "Show one task in full: its subject, description, status, owner, and the tasks it blocks and waits for.".into()
    }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {"taskId": {"type": "string", "description": "The task's id"}},
            "required": ["taskId"],
            "additionalProperties": false
        })
    }

    fn is_read_only(&self, _input: &Value) -> bool {
        true
    }

    async fn call(&self, input: Value, ctx: &ToolContext) -> ToolOutput {
        let id = task_id(&input);
        let list = ctx.todos.lock().unwrap();
        let Some(t) = list.iter().find(|t| id_of(t) == id) else {
            return ToolOutput::error(format!("No task #{id}. TaskList shows the tasks there are."));
        };
        let mut text = format!("Task #{id}: {}\nStatus: {}", str_of(t, "content"), str_of(t, "status"));
        let description = str_of(t, "description");
        if !description.is_empty() {
            text.push_str(&format!("\nDescription: {description}"));
        }
        let owner = str_of(t, "owner");
        if !owner.is_empty() {
            text.push_str(&format!("\nOwner: {owner}"));
        }
        for (key, label) in [("blocks", "Blocks"), ("blockedBy", "Blocked by")] {
            let v = ids(t, key);
            if !v.is_empty() {
                let v: Vec<String> = v.iter().map(|w| format!("#{w}")).collect();
                text.push_str(&format!("\n{label}: {}", v.join(", ")));
            }
        }
        let task = json!({"id": id, "subject": str_of(t, "content"), "description": description,
            "status": str_of(t, "status"), "owner": (!owner.is_empty()).then_some(owner),
            "blocks": ids(t, "blocks"), "blockedBy": ids(t, "blockedBy"), "metadata": t.get("metadata")});
        ToolOutput::text(text).with_structured(json!({"task": task}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn call(t: &dyn Tool, ctx: &ToolContext, input: Value) -> ToolOutput {
        t.validate(&input, ctx).map_err(|e| e.to_string()).unwrap();
        t.call(input, ctx).await
    }

    #[tokio::test]
    async fn tasks_link_change_and_delete() {
        let d = tempfile::tempdir().unwrap();
        let ctx = ToolContext::new(d.path());
        for s in ["Read the code", "Fix it", "Test it"] {
            call(&TaskCreate, &ctx, json!({"subject": s, "description": "d"})).await;
        }
        let out = call(
            &TaskUpdate,
            &ctx,
            json!({"taskId": 3, "addBlockedBy": ["#2"], "owner": "tester",
            "metadata": {"a": 1, "b": 2}}),
        )
        .await;
        assert!(!out.is_error, "{}", out.text_content());
        call(&TaskUpdate, &ctx, json!({"taskId": "3", "metadata": {"a": null}})).await;
        let got = call(&TaskGet, &ctx, json!({"taskId": "3"})).await;
        let task = &got.structured.as_ref().unwrap()["task"];
        assert_eq!(task["blockedBy"], json!(["2"]));
        assert_eq!(task["owner"], "tester");
        assert_eq!(task["metadata"], json!({"b": 2}), "a null removes the key");
        let two = call(&TaskGet, &ctx, json!({"taskId": "2"})).await;
        assert_eq!(two.structured.as_ref().unwrap()["task"]["blocks"], json!(["3"]), "links go both ways");
        let list = call(&TaskList, &ctx, json!({})).await.text_content();
        assert!(list.contains("#3 [pending] Test it (tester) [blocked by #2]"), "{list}");

        call(&TaskUpdate, &ctx, json!({"taskId": "2", "status": "deleted"})).await;
        let list = call(&TaskList, &ctx, json!({})).await.text_content();
        assert!(!list.contains("Fix it") && !list.contains("blocked by"), "{list}");
        let next = call(&TaskCreate, &ctx, json!({"subject": "Ship", "description": "d"})).await;
        assert!(next.text_content().contains("Task #4"), "a new id follows the highest");

        assert!(call(&TaskUpdate, &ctx, json!({"taskId": "9", "status": "completed"})).await.is_error);
        assert!(call(&TaskUpdate, &ctx, json!({"taskId": "1", "addBlocks": ["1"]})).await.is_error);
        assert!(TaskUpdate.validate(&json!({"taskId": "1", "status": "done"}), &ctx).is_err());
    }
}
