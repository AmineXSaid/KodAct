//! Counts given in variables (`KODACT_CONTEXT_WINDOW=128k`), read one way everywhere.

/// `200000`, `200_000`, `200,000`, `200k`, `1.5m`: a count, `k` for thousands and `m` for millions.
pub fn count(text: &str) -> Option<u64> {
    let t = text.trim().to_ascii_lowercase();
    let (number, by) = match (t.strip_suffix('k'), t.strip_suffix('m')) {
        (Some(n), _) => (n.trim_end(), 1_000.0),
        (_, Some(n)) => (n.trim_end(), 1_000_000.0),
        _ => (t.as_str(), 1.0),
    };
    if !number.starts_with(|c: char| c.is_ascii_digit()) {
        return None;
    }
    if by > 1.0 {
        let n: f64 = number.parse().ok()?;
        return Some((n * by) as u64);
    }
    // A comma only between groups of three: `1,5` is not fifteen.
    let mut groups = number.split(',');
    let first = groups.next().unwrap_or_default();
    if number.contains(',') && (first.len() > 3 || !groups.all(|g| g.len() == 3)) {
        return None;
    }
    number.replace(['_', ','], "").parse().ok()
}

/// The count in the variable `name`: `None` when it isn't set, isn't one, or is under `least`.
pub fn from_env(name: &str, least: u64) -> Option<u64> {
    count(&std::env::var(name).ok()?).filter(|n| *n >= least)
}

/// Variables that hold a count, and the least each may be.
const COUNTS: [(&str, u64); 8] = [
    ("KODACT_CONTEXT_WINDOW", 1),
    ("KODACT_MAX_OUTPUT_TOKENS", 1),
    ("KODACT_MAX_THINKING_TOKENS", 0),
    ("KODACT_MAX_RETRIES", 0),
    ("KODACT_MAX_CONCURRENT_REQUESTS", 1),
    ("KODACT_MAX_PARALLEL_AGENTS", 1),
    ("MCP_TIMEOUT", 1),
    ("MCP_TOOL_TIMEOUT", 1),
];

/// Variables that turn something on or off.
const SWITCHES: [&str; 4] = ["KODACT_VERIFY", "KODACT_REMINDERS", "KODACT_FINISH_CHECK", "KODACT_TRUST_FOLDER"];

/// What to tell the person about variables whose value isn't one they take, so the value counts
/// for nothing.
pub fn unread_variables(env: &dyn Fn(&str) -> Option<String>) -> Vec<String> {
    let set = |k: &str| env(k).filter(|v| !v.trim().is_empty());
    let mut out = vec![];
    for (name, least) in COUNTS {
        let Some(v) = set(name) else { continue };
        if count(&v).is_none_or(|n| n < least) {
            out.push(format!(
                "{name} is \"{}\", which is ignored: it takes a whole number{}, as 8000 or 128k",
                v.trim(),
                if least > 0 { " above 0" } else { "" }
            ));
        }
    }
    for name in SWITCHES {
        let Some(v) = set(name) else { continue };
        if !["1", "true", "yes", "on", "0", "false", "no", "off"].contains(&v.trim()) {
            out.push(format!("{name} is \"{}\", which is ignored: it takes 1 or 0", v.trim()));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_are_read_as_people_write_them() {
        for (text, n) in [
            ("200000", 200_000),
            (" 200_000 ", 200_000),
            ("200,000", 200_000),
            ("1,000,000", 1_000_000),
            ("128k", 128_000),
            ("1.5M", 1_500_000),
            ("0", 0),
        ] {
            assert_eq!(count(text), Some(n), "{text}");
        }
        for text in ["", "abc", "-5", "1,5", "12,34", "1.5", "k", "8 thousand", "inf", "nank"] {
            assert_eq!(count(text), None, "{text}");
        }
    }

    #[test]
    fn a_value_that_counts_for_nothing_is_said() {
        let env = |k: &str| {
            Some(match k {
                "KODACT_CONTEXT_WINDOW" => "0".to_string(),
                "KODACT_MAX_RETRIES" => "0".into(),
                "KODACT_MAX_OUTPUT_TOKENS" => "lots".into(),
                "KODACT_VERIFY" => "maybe".into(),
                "KODACT_REMINDERS" => "off".into(),
                _ => return None,
            })
        };
        let said = unread_variables(&env);
        assert_eq!(said.len(), 3, "{said:?}");
        assert!(said[0].starts_with("KODACT_CONTEXT_WINDOW is \"0\""));
        assert!(said[1].starts_with("KODACT_MAX_OUTPUT_TOKENS is \"lots\""));
        assert!(said[2].starts_with("KODACT_VERIFY is \"maybe\""));
    }
}
