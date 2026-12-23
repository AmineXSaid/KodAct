//! Tool calls a model wrote as text (GOALS pillar 4).
//!
//! Small and local models often answer with the call spelled out in their reply instead of as
//! a structured call: `<tool_call>{"name": …, "arguments": {…}}</tool_call>`, or a reply that
//! is nothing but that JSON object. Read as an answer, the turn ends with the work not done and
//! the person looking at a line of JSON. Such a reply is turned back into the call it is.
//!
//! Each family writes calls its own way, and a server that doesn't know the model's format passes
//! them on as text: Hermes and Qwen `<tool_call>`, Qwen3-Coder and Llama `<function=Name>`, GLM
//! `<arg_key>`, Mistral `[TOOL_CALLS]`, Llama `<|python_tag|>`, Nemotron `<TOOLCALL>`, Granite
//! `<|tool_call|>`, DeepSeek's and Kimi's own tokens, and `invoke` XML (MiniMax and others).
//!
//! Only when it can't be anything else: the reply has no structured call, the text names a
//! tool that exists, and its arguments are a JSON object. JSON shown inside prose (an example,
//! an explanation) is left as text, and a model that calls tools properly never gets here.

use kodact_types::ContentBlock;
use serde_json::Value;

/// What opens a call in one of the formats. The first one in the reply is where the calls start.
const OPENERS: &[&str] = &[
    "<tool_call>",
    "<tool_calls>",
    "<function=",
    "<invoke name=",
    "<function_calls>",
    "<minimax:tool_call>",
    "<TOOLCALL>",
    "<|tool_call|>",
    "<|python_tag|>",
    "[TOOL_CALLS]",
    "<|tool_calls_section_begin|>",
    "<|tool_call_begin|>",
    "<｜tool▁calls▁begin｜>",
    "<｜tool▁call▁begin｜>",
];

/// Tags and tokens around calls that carry nothing themselves.
const AROUND: &[&str] = &[
    "<tool_call>",
    "</tool_call>",
    "<tool_calls>",
    "</tool_calls>",
    "<function_calls>",
    "</function_calls>",
    "<minimax:tool_call>",
    "</minimax:tool_call>",
    "<TOOLCALL>",
    "</TOOLCALL>",
    "<|tool_call|>",
    "<|python_tag|>",
    "<|eom_id|>",
    "<|eot_id|>",
    "<|im_end|>",
    "[TOOL_CALLS]",
    "<|tool_calls_section_begin|>",
    "<|tool_calls_section_end|>",
    "<|tool_call_begin|>",
    "<|tool_call_end|>",
    "<｜tool▁calls▁begin｜>",
    "<｜tool▁calls▁end｜>",
    "<｜tool▁call▁begin｜>",
    "<｜tool▁call▁end｜>",
    "<｜end▁of▁sentence｜>",
    ";",
    ",",
];

/// Between a call's name and its arguments.
const NAME_ENDS: &[&str] = &["<｜tool▁sep｜>", "<|tool_call_argument_begin|>", "[ARGS]"];

type Call = (String, Value);
/// The tool a written name means: itself, or the one it matches but for case.
type Known<'a> = &'a dyn Fn(&str) -> Option<String>;

/// One call read from JSON: the tool and its arguments.
fn as_call(v: &Value, known: Known) -> Option<Call> {
    let obj = v.as_object()?;
    // `{"function": {"name": …, "arguments": …}}`, as chat-completions spell a call.
    let obj = match obj.get("function").and_then(Value::as_object) {
        Some(f) => f,
        None => obj,
    };
    let name = known(["name", "tool", "tool_name"].iter().find_map(|k| obj.get(*k))?.as_str()?)?;
    let args = ["arguments", "parameters", "input", "args"].iter().find_map(|k| obj.get(*k))?;
    // Arguments as a JSON string, as chat-completions send them.
    let args = match args {
        Value::String(s) => serde_json::from_str::<Value>(s).ok()?,
        other => other.clone(),
    };
    args.is_object().then_some((name, args))
}

/// The calls a JSON value is: one, a list of them, or `{"tool_calls": [...]}`.
fn as_calls(v: &Value, known: Known) -> Option<Vec<Call>> {
    let list = v.get("tool_calls").unwrap_or(v);
    match list {
        Value::Array(items) if !items.is_empty() => items.iter().map(|i| as_call(i, known)).collect(),
        other => Some(vec![as_call(other, known)?]),
    }
}

/// The JSON value `s` starts with, and what follows it.
fn leading_json(s: &str) -> Option<(Value, &str)> {
    let mut values = serde_json::Deserializer::from_str(s).into_iter::<Value>();
    let v = values.next()?.ok()?;
    Some((v, &s[values.byte_offset()..]))
}

/// The text without a line break at its start and one at its end: where a tag's value begins and
/// ends on lines of its own, those aren't part of it.
fn value_text(s: &str) -> Value {
    let s = s.strip_prefix('\n').unwrap_or(s);
    Value::String(s.strip_suffix('\n').unwrap_or(s).to_string())
}

/// The arguments of a call written as tags, after its opening tag and up to `end`: each
/// `open` + key + `>` value `</parameter>`. A value may itself hold a closing tag (a file about
/// this format): it ends at one that another argument or the call's end follows.
fn tagged_args<'a>(mut s: &'a str, open: &str, end: &str) -> Option<(Value, &'a str)> {
    const CLOSE: &str = "</parameter>";
    let mut args = serde_json::Map::new();
    loop {
        s = s.trim_start();
        if let Some(rest) = s.strip_prefix(end) {
            return Some((Value::Object(args), rest));
        }
        let (tag, body) = s.strip_prefix(open)?.split_once('>')?;
        // `name="command" string="true"`: the key is the first quoted word.
        let key = match tag.chars().next()? {
            q @ ('"' | '\'') => tag[1..].split(q).next()?,
            _ => tag.trim(),
        };
        let close = body.match_indices(CLOSE).map(|(i, _)| i).find(|i| {
            let after = body[i + CLOSE.len()..].trim_start();
            after.starts_with(open) || after.starts_with(end)
        })?;
        args.insert(key.to_string(), value_text(&body[..close]));
        s = &body[close + CLOSE.len()..];
    }
}

/// GLM's arguments: `<arg_key>k</arg_key><arg_value>v</arg_value>`, any number of them.
fn arg_pairs(mut s: &str) -> Option<(Value, &str)> {
    let mut args = serde_json::Map::new();
    while let Some(rest) = s.trim_start().strip_prefix("<arg_key>") {
        let (key, rest) = rest.split_once("</arg_key>")?;
        let (value, rest) = rest.trim_start().strip_prefix("<arg_value>")?.split_once("</arg_value>")?;
        args.insert(key.trim().to_string(), Value::String(value.to_string()));
        s = rest;
    }
    Some((Value::Object(args), s))
}

/// The calls `s` starts with (one, or a JSON list of them), and what follows.
fn next_calls<'a>(s: &'a str, known: Known) -> Option<(Vec<Call>, &'a str)> {
    if s.starts_with(['{', '[']) {
        let (v, rest) = leading_json(s)?;
        return Some((as_calls(&v, known)?, rest));
    }
    if let Some(rest) = s.strip_prefix("<function=") {
        let (name, body) = rest.split_once('>')?;
        let name = known(name.trim().trim_matches('"'))?;
        let (args, rest) = if body.trim_start().starts_with('{') {
            let (v, rest) = leading_json(body.trim_start())?;
            (v, rest.trim_start().strip_prefix("</function>").unwrap_or(rest))
        } else {
            tagged_args(body, "<parameter=", "</function>")?
        };
        return Some((vec![(name, args)], rest));
    }
    if let Some(rest) = s.strip_prefix("<invoke name=") {
        let (tag, body) = rest.split_once('>')?;
        let name = known(tag.trim().trim_matches(['"', '\'']))?;
        let (args, rest) = tagged_args(body, "<parameter name=", "</invoke>")?;
        return Some((vec![(name, args)], rest));
    }
    // The name, then its arguments: `Bash[ARGS]{…}`, `functions.Bash:0<|…|>{…}`, DeepSeek's
    // `function<｜tool▁sep｜>Bash` with a fenced object, GLM's `Bash` and its pairs.
    let word =
        |s: &'a str| s.split_at(s.find(|c: char| !(c.is_alphanumeric() || "_-.:".contains(c))).unwrap_or(s.len()));
    let skip = |s: &'a str| {
        let s = s.trim_start();
        NAME_ENDS.iter().find_map(|t| s.strip_prefix(t)).unwrap_or(s).trim_start()
    };
    let (mut name, mut rest) = word(s);
    if name == "function" && rest.starts_with(NAME_ENDS[0]) {
        (name, rest) = word(skip(rest));
    }
    let name = name.strip_prefix("functions.").unwrap_or(name);
    let name = match name.rsplit_once(':') {
        Some((n, i)) if i.chars().all(|c| c.is_ascii_digit()) => n,
        _ => name,
    };
    let name = known(name)?;
    let rest = skip(rest);
    let fenced = rest.strip_prefix("```json").map(str::trim_start);
    let (args, rest) = match fenced.unwrap_or(rest) {
        r if r.starts_with('{') => leading_json(r)?,
        r if r.starts_with("<arg_key>") || r.starts_with("</tool_call>") => arg_pairs(r)?,
        _ => return None,
    };
    let rest = if fenced.is_some() { rest.trim_start().strip_prefix("```")? } else { rest };
    Some((vec![(name, args)], rest))
}

/// The calls that make up all of `s`; `None` when anything else is in it.
fn all_calls(mut s: &str, known: Known) -> Option<Vec<Call>> {
    let mut calls = vec![];
    loop {
        s = s.trim_start();
        if s.is_empty() {
            return (!calls.is_empty()).then_some(calls);
        }
        if let Some(rest) = AROUND.iter().find_map(|t| s.strip_prefix(t)) {
            s = rest;
            continue;
        }
        let (more, rest) = next_calls(s, known)?;
        calls.extend(more);
        s = rest;
    }
}

/// The text without a Markdown code fence around all of it.
fn unfenced(text: &str) -> &str {
    let t = text.trim();
    let Some(rest) = t.strip_prefix("```") else { return t };
    let Some(body) = rest.strip_suffix("```") else { return t };
    // Drop the language tag on the opening line.
    match body.split_once('\n') {
        Some((tag, inner)) if tag.chars().all(|c| c.is_ascii_alphanumeric()) => inner.trim(),
        _ => t,
    }
}

/// The calls in `text` and the text before them, or `None` when it is an ordinary answer.
fn parse(text: &str, known: Known) -> Option<(String, Vec<Call>)> {
    // Prose between or after the calls makes it prose about calls.
    if let Some(first) = OPENERS.iter().filter_map(|o| text.find(o)).min() {
        return Some((text[..first].trim().to_string(), all_calls(&text[first..], known)?));
    }
    // The whole reply is one call, or a list of them.
    let v: Value = serde_json::from_str(unfenced(text)).ok()?;
    Some((String::new(), as_calls(&v, known)?))
}

/// Turn a reply that is a tool call written as text into that call. `known` gives the
/// tool a name means, if there is one. Returns the tools called, empty when the reply was left as it is.
pub(crate) fn promote(content: &mut Vec<ContentBlock>, known: Known) -> Vec<String> {
    if content.iter().any(|b| matches!(b, ContentBlock::ToolUse { .. } | ContentBlock::ServerToolUse { .. })) {
        return vec![];
    }
    // One text block carries the answer; several is not a shape this reads.
    let mut texts = content.iter().enumerate().filter_map(|(i, b)| match b {
        ContentBlock::Text { text, .. } if !text.trim().is_empty() => Some((i, text.clone())),
        _ => None,
    });
    let (Some((at, text)), None) = (texts.next(), texts.next()) else { return vec![] };
    let Some((before, calls)) = parse(&text, known) else { return vec![] };
    let names: Vec<String> = calls.iter().map(|(n, _)| n.clone()).collect();
    let mut blocks: Vec<ContentBlock> = vec![];
    if !before.is_empty() {
        blocks.push(ContentBlock::text(before));
    }
    for (name, input) in calls {
        blocks.push(ContentBlock::ToolUse {
            id: format!("textcall_{}", kodact_types::new_uuid().replace('-', "")),
            name,
            input,
            cache_control: None,
            provider: None,
        });
    }
    content.splice(at..=at, blocks);
    names
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn known(name: &str) -> Option<String> {
        ["Bash", "Read"].iter().find(|t| t.eq_ignore_ascii_case(name)).map(|t| t.to_string())
    }

    fn calls(content: &[ContentBlock]) -> Vec<(String, Value)> {
        content
            .iter()
            .filter_map(|b| match b {
                ContentBlock::ToolUse { name, input, .. } => Some((name.clone(), input.clone())),
                _ => None,
            })
            .collect()
    }

    fn promoted(text: &str) -> Option<Vec<ContentBlock>> {
        let mut content = vec![ContentBlock::text(text)];
        (!promote(&mut content, &known).is_empty()).then_some(content)
    }

    #[test]
    fn tagged_calls_become_calls_and_keep_the_text_before_them() {
        let c = promoted("I'll list the files.\n<tool_call>\n{\"name\": \"Bash\", \"arguments\": {\"command\": \"ls\"}}\n</tool_call>").unwrap();
        assert_eq!(c[0].as_text(), Some("I'll list the files."));
        assert_eq!(calls(&c), vec![("Bash".to_string(), json!({"command": "ls"}))]);
        // Two calls in one reply, and arguments sent as a JSON string.
        let two = "<tool_call>{\"name\":\"Read\",\"arguments\":\"{\\\"file_path\\\":\\\"a\\\"}\"}</tool_call>\n<tool_call>{\"name\":\"Bash\",\"parameters\":{\"command\":\"pwd\"}}</tool_call>";
        let c = promoted(two).unwrap();
        assert_eq!(calls(&c).len(), 2);
        assert_eq!(calls(&c)[0].1, json!({"file_path": "a"}));
        let ids: Vec<&str> = c
            .iter()
            .filter_map(|b| match b {
                ContentBlock::ToolUse { id, .. } => Some(id.as_str()),
                _ => None,
            })
            .collect();
        assert!(ids[0] != ids[1] && ids.iter().all(|i| i.starts_with("textcall_")));
    }

    #[test]
    fn a_reply_that_is_only_the_call_becomes_the_call() {
        let bare = promoted(r#"{"name": "Bash", "arguments": {"command": "ls"}}"#).unwrap();
        assert_eq!(calls(&bare).len(), 1);
        assert_eq!(bare.len(), 1, "no empty text block is left");
        assert!(promoted("```json\n{\"name\": \"Bash\", \"input\": {\"command\": \"ls\"}}\n```").is_some());
        assert!(promoted(r#"{"function": {"name": "Read", "arguments": "{\"file_path\": \"a\"}"}}"#).is_some());
        assert!(promoted(r#"[{"name": "Read", "arguments": {"file_path": "a"}}]"#).is_some());
    }

    #[test]
    fn an_answer_is_left_as_it_is() {
        for text in [
            "Done. All tests pass.",
            // JSON shown inside prose is an example, not a call.
            "To list files the call is {\"name\": \"Bash\", \"arguments\": {\"command\": \"ls\"}} as shown.",
            // A tool that doesn't exist, arguments that aren't an object, JSON that is data.
            r#"{"name": "Teleport", "arguments": {"to": "mars"}}"#,
            r#"{"name": "Bash", "arguments": "ls"}"#,
            r#"{"name": "Bash"}"#,
            r#"{"users": 3, "name": "Bash"}"#,
            // Tags with prose between or after them, or cut off inside the call.
            "<tool_call>{\"name\":\"Bash\",\"arguments\":{\"command\":\"ls\"}}</tool_call> and then I will read it",
            "<tool_call>{\"name\":\"Bash\",\"arguments\":{\"command\":\"ls",
            "Qwen writes `<function=Bash>` and closes it with `</function>`.",
            "<function=Teleport><parameter=to>mars</parameter></function>",
            "Mistral starts a call with [TOOL_CALLS] and then the list.",
            "<tool_call>not json</tool_call>",
            "",
        ] {
            assert!(promoted(text).is_none(), "{text}");
        }
        // A reply that already has a structured call is never touched.
        let mut content = vec![
            ContentBlock::text(r#"{"name": "Bash", "arguments": {"command": "ls"}}"#),
            ContentBlock::ToolUse {
                id: "t1".into(),
                name: "Read".into(),
                input: json!({"file_path": "a"}),
                cache_control: None,
                provider: None,
            },
        ];
        let before = content.clone();
        assert!(promote(&mut content, &known).is_empty());
        assert_eq!(content, before);
    }

    #[test]
    fn reasoning_before_the_call_is_kept() {
        let mut content = vec![
            ContentBlock::Thinking { thinking: "plan".into(), signature: String::new() },
            ContentBlock::text(r#"{"name": "Bash", "arguments": {"command": "ls"}}"#),
        ];
        assert_eq!(promote(&mut content, &known), vec!["Bash".to_string()]);
        assert!(matches!(content[0], ContentBlock::Thinking { .. }));
        assert!(matches!(content[1], ContentBlock::ToolUse { .. }));
    }

    /// One reply in each family's own format, as a server that doesn't convert it passes it on.
    #[test]
    fn each_familys_format_becomes_the_call() {
        let ls = json!({"command": "ls -la\necho 'a > b'"});
        let raw = "ls -la\necho 'a > b'";
        let j = ls.to_string();
        let one = json!({"name": "Bash", "arguments": ls}).to_string();
        for (family, text) in [
            ("qwen3-coder", format!("<tool_call>\n<function=Bash>\n<parameter=command>\n{raw}\n</parameter>\n</function>\n</tool_call>")),
            ("qwen3-coder, no wrapper", format!("<function=Bash>\n<parameter=command>\n{raw}\n</parameter>\n</function>")),
            ("llama 3 function", format!("<function=Bash>{j}</function>")),
            ("llama 3.1", format!("<|python_tag|>{{\"name\": \"Bash\", \"parameters\": {j}}}<|eom_id|>")),
            ("mistral list", format!("[TOOL_CALLS][{one}]")),
            ("mistral v11", format!("[TOOL_CALLS]Bash[ARGS]{j}")),
            ("nemotron", format!("<TOOLCALL>[{one}]</TOOLCALL>")),
            ("granite", format!("<|tool_call|>[{one}]")),
            ("glm", format!("<tool_call>Bash\n<arg_key>command</arg_key>\n<arg_value>{raw}</arg_value>\n</tool_call>")),
            ("deepseek v3", format!("<｜tool▁calls▁begin｜><｜tool▁call▁begin｜>function<｜tool▁sep｜>Bash\n```json\n{j}\n```<｜tool▁call▁end｜><｜tool▁calls▁end｜>")),
            ("deepseek v3.1", format!("<｜tool▁calls▁begin｜><｜tool▁call▁begin｜>Bash<｜tool▁sep｜>{j}<｜tool▁call▁end｜><｜tool▁calls▁end｜>")),
            ("kimi", format!("<|tool_calls_section_begin|><|tool_call_begin|>functions.Bash:0<|tool_call_argument_begin|>{j}<|tool_call_end|><|tool_calls_section_end|>")),
            ("xml", format!("<function_calls>\n<invoke name=\"Bash\">\n<parameter name=\"command\">{raw}</parameter>\n</invoke>\n</function_calls>")),
            ("hermes, end tag dropped", format!("<tool_call>{one}")),
            ("tool_calls object", format!("{{\"tool_calls\": [{one}]}}")),
            ("tool and args", json!({"tool": "Bash", "args": ls}).to_string()),
            ("lower case", json!({"name": "bash", "arguments": ls}).to_string()),
        ] {
            let c = promoted(&format!("I'll look.\n{text}")).or_else(|| promoted(&text));
            assert_eq!(calls(&c.unwrap_or_default()), vec![("Bash".to_string(), ls.clone())], "{family}: {text}");
        }
    }

    #[test]
    fn several_calls_and_values_that_hold_tags_are_read_whole() {
        let two = "<function=Read>\n<parameter=file_path>\na.py\n</parameter>\n<parameter=limit>\n5\n</parameter>\n</function>\n<function=Bash>\n<parameter=command>\npwd\n</parameter>\n</function>";
        let c = calls(&promoted(two).unwrap());
        assert_eq!(c[0], ("Read".to_string(), json!({"file_path": "a.py", "limit": "5"})));
        assert_eq!(c[1].1, json!({"command": "pwd"}));
        let doc = "<function=Bash><parameter=command>echo '</parameter> ends it'</parameter></function>";
        assert_eq!(calls(&promoted(doc).unwrap())[0].1, json!({"command": "echo '</parameter> ends it'"}));
        // Prose after a call, in any format, is prose about calls.
        assert!(promoted("<function=Bash>{\"command\": \"ls\"}</function> would list them.").is_none());
    }
}
