//! `requestParams`: fields the user adds to every request for a model, for the parameters a
//! server has of its own (NVIDIA's `reasoning_budget`, vLLM's `chat_template_kwargs`,
//! `top_p`, `repetition_penalty`…). KodAct doesn't know them, so it passes them through.
//!
//! Keyed by model: the exact id, a prefix pattern (`nvidia/*`), or `*` for every model. The
//! fields of every matching entry are merged, the broader first (`*`, then shorter prefixes,
//! then the exact id), so the most specific wins. An object merges into the one KodAct sends
//! field by field; `null` takes a field out. They go on last, over what KodAct set.

use std::sync::RwLock;

use serde_json::{Map, Value};

/// Fields KodAct writes itself and can't let a setting replace: the conversation and its
/// framing. Everything else may be overridden.
pub const RESERVED: &[&str] = &["model", "messages", "tools", "stream", "stream_options"];

fn table() -> &'static RwLock<Entries> {
    static T: std::sync::OnceLock<RwLock<Entries>> = std::sync::OnceLock::new();
    T.get_or_init(Default::default)
}

/// Replace the configured entries (pattern → fields). Reserved fields are dropped; the
/// returned warnings say which.
pub fn configure(entries: Vec<(String, Map<String, Value>)>) -> Vec<String> {
    let (entries, warnings) = clean(entries);
    *table().write().unwrap() = entries;
    warnings
}

type Entries = Vec<(String, Map<String, Value>)>;

fn clean(entries: Entries) -> (Entries, Vec<String>) {
    let mut warnings = vec![];
    let entries = entries
        .into_iter()
        .map(|(pattern, mut fields)| {
            for k in RESERVED {
                if fields.remove(*k).is_some() {
                    warnings.push(format!("requestParams.{pattern}.{k}: KodAct sets this field itself; ignored"));
                }
            }
            (pattern, fields)
        })
        .collect();
    (entries, warnings)
}

fn matches(pattern: &str, model: &str) -> Option<usize> {
    match pattern.strip_suffix('*') {
        Some(prefix) if model.starts_with(prefix) => Some(prefix.len()),
        None if pattern == model => Some(usize::MAX),
        _ => None,
    }
}

/// The fields configured for `model`, merged broadest first.
pub fn for_model(model: &str) -> Map<String, Value> {
    fields_in(&table().read().unwrap(), model)
}

fn fields_in(t: &[(String, Map<String, Value>)], model: &str) -> Map<String, Value> {
    let mut hits: Vec<(usize, &Map<String, Value>)> =
        t.iter().filter_map(|(p, f)| matches(p, model).map(|n| (n, f))).collect();
    hits.sort_by_key(|(n, _)| *n);
    let mut out = Value::Object(Map::new());
    for (_, f) in hits {
        merge(&mut out, &Value::Object(f.clone()), true);
    }
    match out {
        Value::Object(m) => m,
        _ => Map::new(),
    }
}

/// Add the fields configured for `model` to a request body.
pub fn apply(model: &str, body: &mut Value) {
    apply_fields(for_model(model), body);
}

fn apply_fields(fields: Map<String, Value>, body: &mut Value) {
    if !fields.is_empty() {
        merge(body, &Value::Object(fields), false);
    }
}

/// Merge `add` into `into`: objects field by field, anything else replaced; `null` removes the
/// field (or, with `keep_null`, is kept so a later merge into the body can remove it).
fn merge(into: &mut Value, add: &Value, keep_null: bool) {
    let (Value::Object(dst), Value::Object(src)) = (into, add) else { return };
    for (k, v) in src {
        match v {
            Value::Null if !keep_null => {
                dst.remove(k);
            }
            Value::Object(_) if dst.get(k).is_some_and(Value::is_object) => {
                merge(dst.get_mut(k).unwrap(), v, keep_null)
            }
            Value::Object(o) if !keep_null => {
                let mut fresh = Value::Object(Map::new());
                merge(&mut fresh, &Value::Object(o.clone()), false);
                dst.insert(k.clone(), fresh);
            }
            _ => {
                dst.insert(k.clone(), v.clone());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn obj(v: Value) -> Map<String, Value> {
        v.as_object().unwrap().clone()
    }

    #[test]
    fn specific_entries_win_objects_merge_and_null_removes() {
        let (t, w) = clean(vec![
            ("*".into(), obj(json!({"top_p": 0.9, "seed": 1}))),
            ("nvidia/*".into(), obj(json!({"top_p": 0.95, "chat_template_kwargs": {"thinking": true}}))),
            (
                "nvidia/nemotron-x".into(),
                obj(json!({"reasoning_budget": 16384, "seed": null, "model": "other", "temperature": 0.6})),
            ),
        ]);
        assert_eq!(w, ["requestParams.nvidia/nemotron-x.model: KodAct sets this field itself; ignored"]);
        let mut body = json!({"model": "nvidia/nemotron-x", "messages": [], "temperature": 0.2, "chat_template_kwargs": {"reasoning_effort": 50}});
        apply_fields(fields_in(&t, "nvidia/nemotron-x"), &mut body);
        assert_eq!(
            body,
            json!({"model": "nvidia/nemotron-x", "messages": [], "temperature": 0.6, "top_p": 0.95,
                   "reasoning_budget": 16384, "chat_template_kwargs": {"reasoning_effort": 50, "thinking": true}})
        );
        let mut other = json!({"model": "gpt-4o"});
        apply_fields(fields_in(&t, "gpt-4o"), &mut other);
        assert_eq!(other, json!({"model": "gpt-4o", "top_p": 0.9, "seed": 1}));
        assert!(fields_in(&[], "gpt-4o").is_empty());
    }
}
