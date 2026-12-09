//! `--json-schema`: read the final reply as JSON and check it against the schema, so a reply
//! that doesn't fit is sent back to the model with what's wrong instead of ending the run.
//!
//! The checker covers the keywords structured-output schemas use: `type`, `properties`,
//! `required`, `additionalProperties: false`, `items`, `enum`, `const`, `minItems`/`maxItems`,
//! `minLength`/`maxLength`, `minimum`/`maximum`, `anyOf`/`oneOf`, and local `$ref`s
//! (`#/$defs/...`, `#/definitions/...`). Keywords it doesn't know pass.

use serde_json::Value;

/// The reply's JSON: the whole text, or the one fenced block it holds (models often fence it).
pub fn reply_json(text: &str) -> Option<Value> {
    let t = text.trim();
    if let Ok(v) = serde_json::from_str(t) {
        return Some(v);
    }
    let start = t.find("```")?;
    let after = &t[start + 3..];
    let body = after.split_once('\n').map(|(_, b)| b)?;
    let end = body.rfind("```")?;
    serde_json::from_str(body[..end].trim()).ok()
}

/// What in `v` breaks `schema`, at most a few, each with where it is (`$.a.b[0]`).
pub fn problems(schema: &Value, v: &Value) -> Vec<String> {
    let mut out = vec![];
    check(schema, schema, v, "$", &mut out);
    out.truncate(8);
    out
}

fn type_ok(t: &str, v: &Value) -> bool {
    match t {
        "object" => v.is_object(),
        "array" => v.is_array(),
        "string" => v.is_string(),
        "number" => v.is_number(),
        "integer" => v.as_i64().is_some() || v.as_u64().is_some() || v.as_f64().is_some_and(|f| f.fract() == 0.0),
        "boolean" => v.is_boolean(),
        "null" => v.is_null(),
        _ => true,
    }
}

fn resolve<'a>(root: &'a Value, r: &str) -> Option<&'a Value> {
    let path = r.strip_prefix("#")?;
    root.pointer(path)
}

fn check(root: &Value, s: &Value, v: &Value, at: &str, out: &mut Vec<String>) {
    let Some(obj) = s.as_object() else { return };
    if let Some(r) = obj.get("$ref").and_then(Value::as_str) {
        if let Some(target) = resolve(root, r) {
            check(root, target, v, at, out);
        }
        return;
    }
    match obj.get("type") {
        Some(Value::String(t)) if !type_ok(t, v) => {
            out.push(format!("{at} should be {t}, got {}", kind(v)));
            return;
        }
        Some(Value::Array(ts)) if !ts.iter().filter_map(Value::as_str).any(|t| type_ok(t, v)) => {
            out.push(format!("{at} should be one of {}, got {}", Value::Array(ts.clone()), kind(v)));
            return;
        }
        _ => {}
    }
    if let Some(e) = obj.get("enum").and_then(Value::as_array) {
        if !e.contains(v) {
            out.push(format!("{at} must be one of {}", Value::Array(e.clone())));
        }
    }
    if let Some(c) = obj.get("const") {
        if c != v {
            out.push(format!("{at} must be {c}"));
        }
    }
    for key in ["anyOf", "oneOf"] {
        if let Some(alts) = obj.get(key).and_then(Value::as_array) {
            let fits = alts.iter().filter(|a| problems_under(root, a, v)).count();
            if (key == "anyOf" && fits == 0) || (key == "oneOf" && fits != 1) {
                out.push(format!("{at} matches {fits} of the {key} alternatives"));
            }
        }
    }
    let num = |k: &str| obj.get(k).and_then(Value::as_f64);
    if let Some(n) = v.as_f64() {
        if num("minimum").is_some_and(|m| n < m) || num("maximum").is_some_and(|m| n > m) {
            out.push(format!("{at} = {n} is out of range"));
        }
    }
    if let Some(s) = v.as_str() {
        let len = s.chars().count() as f64;
        if num("minLength").is_some_and(|m| len < m) || num("maxLength").is_some_and(|m| len > m) {
            out.push(format!("{at} has the wrong length ({len})"));
        }
    }
    if let Some(items) = v.as_array() {
        let len = items.len() as f64;
        if num("minItems").is_some_and(|m| len < m) || num("maxItems").is_some_and(|m| len > m) {
            out.push(format!("{at} has {len} items, outside minItems/maxItems"));
        }
        if let Some(item) = obj.get("items") {
            for (i, x) in items.iter().enumerate() {
                check(root, item, x, &format!("{at}[{i}]"), out);
            }
        }
    }
    if let Some(map) = v.as_object() {
        let props = obj.get("properties").and_then(Value::as_object);
        for r in obj.get("required").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str) {
            if !map.contains_key(r) {
                out.push(format!("{at}.{r} is required but missing"));
            }
        }
        for (k, x) in map {
            match props.and_then(|p| p.get(k)) {
                Some(ps) => check(root, ps, x, &format!("{at}.{k}"), out),
                None => match obj.get("additionalProperties") {
                    Some(Value::Bool(false)) => out.push(format!("{at}.{k} is not allowed")),
                    Some(extra @ Value::Object(_)) => check(root, extra, x, &format!("{at}.{k}"), out),
                    _ => {}
                },
            }
        }
    }
}

fn problems_under(root: &Value, s: &Value, v: &Value) -> bool {
    let mut out = vec![];
    check(root, s, v, "$", &mut out);
    out.is_empty()
}

fn kind(v: &Value) -> &'static str {
    match v {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_plain_and_fenced_json() {
        assert_eq!(reply_json(" {\"a\": 1} "), Some(json!({"a": 1})));
        assert_eq!(reply_json("Here it is:\n```json\n{\"a\": 2}\n```"), Some(json!({"a": 2})));
        assert_eq!(reply_json("no json here"), None);
    }

    #[test]
    fn finds_what_breaks_the_schema() {
        let s = json!({
            "type": "object",
            "properties": {
                "name": {"type": "string"},
                "tags": {"type": "array", "items": {"$ref": "#/$defs/tag"}},
                "level": {"enum": ["low", "high"]}
            },
            "required": ["name", "level"],
            "additionalProperties": false,
            "$defs": {"tag": {"type": "string", "maxLength": 3}}
        });
        assert!(problems(&s, &json!({"name": "x", "level": "low", "tags": ["ab"]})).is_empty());
        let p = problems(&s, &json!({"name": 3, "tags": ["abcd"], "extra": true}));
        let all = p.join("\n");
        for want in [
            "$.name should be string",
            "$.level is required",
            "$.tags[0] has the wrong length",
            "$.extra is not allowed",
        ] {
            assert!(all.contains(want), "{want} missing in:\n{all}");
        }
        assert_eq!(problems(&json!({"type": "integer"}), &json!(2.0)), Vec::<String>::new());
        assert_eq!(
            problems(&json!({"anyOf": [{"type": "string"}, {"type": "null"}]}), &json!(null)),
            Vec::<String>::new()
        );
    }
}
