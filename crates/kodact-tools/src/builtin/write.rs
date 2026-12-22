use kodact_permissions::Subject;
use serde_json::{json, Value};

use super::str_arg;
use crate::{expand_path, Tool, ToolContext, ToolOutput};

pub struct Write;

#[async_trait::async_trait]
impl Tool for Write {
    fn name(&self) -> &str {
        "Write"
    }

    fn description(&self) -> String {
        "Write a file to the local filesystem, replacing it if it exists. `file_path` must be absolute.\n\n\
         - An existing file must have been read with Read first in this conversation.\n\
         - Prefer Edit for changes to existing files; Write sends the whole file.\n\
         - Do not create documentation or README files unless asked."
            .into()
    }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "file_path": {"type": "string", "description": "The absolute path to the file to write"},
                "content": {"type": "string", "description": "The content to write to the file"}
            },
            "required": ["file_path", "content"],
            "additionalProperties": false
        })
    }

    fn permission_subject(&self, input: &Value, ctx: &ToolContext) -> Subject {
        Subject::Path { path: expand_path(str_arg(input, "file_path"), &ctx.project_dir), write: true }
    }

    fn validate(&self, input: &Value, ctx: &ToolContext) -> Result<(), String> {
        crate::validate_required(&self.input_schema(), input)?;
        let path = expand_path(str_arg(input, "file_path"), &ctx.project_dir);
        if path.is_dir() {
            return Err(format!("{} is a directory", path.display()));
        }
        ctx.files.check_writable(&path)
    }

    async fn call(&self, input: Value, ctx: &ToolContext) -> ToolOutput {
        let path = expand_path(str_arg(&input, "file_path"), &ctx.project_dir);
        let content = str_arg(&input, "content");
        let existed = path.exists();
        let read = if existed { crate::util::read_text(&path) } else { None };
        let encoding = read.as_ref().map_or(crate::util::Encoding::Utf8, |r| r.1);
        let old = read.map(|r| r.0);
        // Over a file that exists, a line standing for text left out replaces that text.
        if let Some((n, line)) = old.as_deref().and_then(|o| super::omission::added_placeholder(o, content)) {
            if ctx.files.refuse_once(&path, line) {
                return ToolOutput::error(super::omission::refusal("content", n, line));
            }
        }
        ctx.checkpoint(&path);
        if let Some(parent) = path.parent() {
            if let Err(e) = std::fs::create_dir_all(parent) {
                return ToolOutput::error(format!("Could not create {}: {e}", parent.display()));
            }
        }
        // A rewrite keeps the file's line endings and encoding: over a CRLF file (a Windows
        // script, a .sln) a body written with \n would otherwise change every line, and the diff
        // and blame with it.
        let crlf = old.as_deref().is_some_and(|o| o.contains("\r\n")) && !content.contains("\r\n");
        let body = if crlf { content.replace('\n', "\r\n") } else { content.to_string() };
        // A byte order mark is invisible in what the model read, so its body lacks it.
        let bom = old.as_deref().is_some_and(|o| o.starts_with('\u{feff}')) && !body.starts_with('\u{feff}');
        let body = if bom { format!("\u{feff}{body}") } else { body };
        let bytes = match crate::util::encode_text(&body, encoding) {
            Ok(b) => b,
            Err(e) => return ToolOutput::error(e),
        };
        if let Err(e) = std::fs::write(&path, bytes) {
            return ToolOutput::error(format!("Could not write {}: {e}", path.display()));
        }
        ctx.files.record_write(&path);
        let structured = json!({
            "type": if existed { "update" } else { "create" },
            "filePath": path,
            "content": content,
            "originalFile": old,
            "structuredPatch": old
                .as_deref()
                .map(|o| super::edit::patch_hunks(&if crlf { o.replace("\r\n", "\n") } else { o.to_string() }, content))
                .unwrap_or_default(),
        });
        let msg = if existed {
            format!("The file {} has been updated.", path.display())
        } else {
            format!("File created successfully at: {}", path.display())
        };
        ToolOutput::text(msg).with_structured(structured)
    }
}
