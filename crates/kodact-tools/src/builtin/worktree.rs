//! EnterWorktree and ExitWorktree: move the session into a git worktree of its
//! repository, and back out of it.
//!
//! The tools create or remove the worktree; the session itself moves when the
//! step ends: the engine ends the turn on a result that carries `moveTo`, and
//! the driver rebuilds the session in that directory and goes on with the task.

use std::path::{Path, PathBuf};

use kodact_permissions::Subject;
use serde_json::{json, Value};

use crate::{Tool, ToolContext, ToolOutput};

/// Where KodAct keeps a repository's worktrees, under its root.
pub const WORKTREES_DIR: &str = ".kodact/worktrees";

/// A worktree name: letters, digits, `-`, `_` and `.`, not starting with `.`.
pub fn valid_worktree_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('.')
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
}

/// The KodAct worktree `dir` is in, with the repository that owns it.
fn kodact_worktree(dir: &Path) -> Option<(PathBuf, PathBuf)> {
    let root = kodact_git::repo_root(dir)?;
    let main = kodact_git::main_repo(&root)?;
    let inside = root.parent().is_some_and(|p| p.ends_with(WORKTREES_DIR));
    inside.then_some((root, main))
}

fn canonical(p: PathBuf) -> PathBuf {
    kodact_platform::path::canonicalize(&p).unwrap_or(p)
}

pub struct EnterWorktree;

#[async_trait::async_trait]
impl Tool for EnterWorktree {
    fn name(&self) -> &str {
        "EnterWorktree"
    }

    fn description(&self) -> String {
        "Move this session into a new git worktree of the repository (its own directory and branch \
         `kodact/<name>`), so the work stays apart from the user's checkout. Use it only when the user asks \
         to work in a worktree. The session moves there once this step ends; continue the task there. \
         Leave with ExitWorktree."
            .into()
    }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "name": {"type": "string", "description": "Name of the worktree (letters, digits, '-', '_', '.'); a new one is picked if left out"}
            },
            "additionalProperties": false
        })
    }

    fn permission_subject(&self, input: &Value, _ctx: &ToolContext) -> Subject {
        Subject::Name(input.get("name").and_then(Value::as_str).unwrap_or("").trim().to_string())
    }

    fn validate(&self, input: &Value, ctx: &ToolContext) -> Result<(), String> {
        let name = input.get("name").and_then(Value::as_str).unwrap_or("").trim();
        if !name.is_empty() && !valid_worktree_name(name) {
            return Err(format!("worktree name {name:?}: use letters, digits, '-', '_' and '.'"));
        }
        if kodact_git::repo_root(&ctx.project_dir).is_none() {
            return Err("EnterWorktree needs a git repository, and this directory is not in one".into());
        }
        if let Some((here, _)) = kodact_worktree(&ctx.project_dir) {
            return Err(format!(
                "this session is already in the worktree {}; leave it with ExitWorktree first",
                here.display()
            ));
        }
        Ok(())
    }

    async fn call(&self, input: Value, ctx: &ToolContext) -> ToolOutput {
        let Some(root) = kodact_git::repo_root(&ctx.project_dir) else {
            return ToolOutput::error("EnterWorktree needs a git repository");
        };
        let name = match input.get("name").and_then(Value::as_str).unwrap_or("").trim() {
            "" => format!("wt-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]),
            n => n.to_string(),
        };
        let path = root.join(WORKTREES_DIR).join(&name);
        let branch = format!("kodact/{name}");
        let made = !path.exists();
        if made {
            if let Err(e) = kodact_git::add_worktree(&root, &path, &branch) {
                return ToolOutput::error(format!("git could not create the worktree: {e}"));
            }
            let _ = kodact_git::exclude(&root, ".kodact/worktrees/");
        }
        let path = canonical(path);
        let branch = kodact_git::current_branch(&path).unwrap_or(branch);
        let how = if made { "Created" } else { "Reusing" };
        ToolOutput::text(format!(
            "{how} the worktree {} on branch {branch}. The session moves there when this step ends; \
             continue the task there. Files in {} are not changed by work in the worktree.",
            path.display(),
            root.display()
        ))
        .with_structured(json!({"moveTo": path, "worktree": {"path": path, "branch": branch, "created": made}}))
    }
}

pub struct ExitWorktree;

#[async_trait::async_trait]
impl Tool for ExitWorktree {
    fn name(&self) -> &str {
        "ExitWorktree"
    }

    fn description(&self) -> String {
        "Leave the worktree EnterWorktree (or `--worktree`) moved this session into, and go back to the \
         repository. `action: \"keep\"` leaves the worktree and its branch for later; `\"remove\"` deletes \
         them, and refuses while they hold uncommitted changes or commits the repository lacks unless \
         `discard_changes` is true. Ask the user before discarding work."
            .into()
    }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "action": {"type": "string", "enum": ["keep", "remove"], "description": "Keep the worktree, or remove it and its branch"},
                "discard_changes": {"type": "boolean", "description": "With remove: delete uncommitted changes and unmerged commits too"}
            },
            "required": ["action"],
            "additionalProperties": false
        })
    }

    fn permission_subject(&self, input: &Value, _ctx: &ToolContext) -> Subject {
        Subject::Name(input.get("action").and_then(Value::as_str).unwrap_or("").to_string())
    }

    fn validate(&self, input: &Value, ctx: &ToolContext) -> Result<(), String> {
        crate::validate_required(&self.input_schema(), input)?;
        if !matches!(input.get("action").and_then(Value::as_str), Some("keep" | "remove")) {
            return Err("action must be \"keep\" or \"remove\"".into());
        }
        if kodact_worktree(&ctx.project_dir).is_none() {
            return Err("this session is not in a KodAct worktree; there is nothing to leave".into());
        }
        Ok(())
    }

    async fn call(&self, input: Value, ctx: &ToolContext) -> ToolOutput {
        let Some((here, main)) = kodact_worktree(&ctx.project_dir) else {
            return ToolOutput::error("this session is not in a KodAct worktree");
        };
        let main = canonical(main);
        let branch = kodact_git::current_branch(&here);
        let remove = input.get("action").and_then(Value::as_str) == Some("remove");
        let discard = input.get("discard_changes").and_then(Value::as_bool).unwrap_or(false);
        let mut text = format!("Leaving the worktree {}", here.display());
        if remove {
            let dirty = kodact_git::is_dirty(&here);
            let ahead = kodact_git::head(&main).and_then(|b| kodact_git::commits_ahead(&here, &b)).unwrap_or(0);
            if (dirty || ahead > 0) && !discard {
                let mut what = vec![];
                if dirty {
                    what.push("uncommitted changes".to_string());
                }
                if ahead > 0 {
                    what.push(format!("{ahead} commit(s) the repository's HEAD lacks"));
                }
                return ToolOutput::error(format!(
                    "The worktree holds {}. Merge or keep them (action \"keep\"), or, if the user agrees to lose \
                     them, call again with discard_changes: true.",
                    what.join(" and ")
                ));
            }
            let removed = if dirty || discard {
                kodact_git::force_remove_worktree(&main, &here)
            } else {
                kodact_git::remove_worktree(&main, &here)
            };
            if let Err(e) = removed {
                return ToolOutput::error(format!("git could not remove the worktree: {e}"));
            }
            if let Some(b) = &branch {
                let _ = if ahead > 0 {
                    kodact_git::force_delete_branch(&main, b)
                } else {
                    kodact_git::delete_branch(&main, b)
                };
            }
            text.push_str(" and removing it");
            if let Some(b) = &branch {
                text.push_str(&format!(" with its branch {b}"));
            }
        } else if let Some(b) = &branch {
            text.push_str(&format!("; it stays there, on branch {b}"));
        }
        text.push_str(&format!(". The session moves back to {} when this step ends.", main.display()));
        ToolOutput::text(text).with_structured(json!({
            "moveTo": main,
            "worktree": {"path": here, "branch": branch, "removed": remove}
        }))
    }
}
