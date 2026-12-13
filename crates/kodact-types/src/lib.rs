//! Wire types shared by every KodAct crate.
//!
//! * [`api`] mirrors the Messages API: content blocks, messages,
//!   usage and the server-sent stream events.
//! * [`sdk`] is the newline-delimited JSON protocol spoken on stdout/stdin in
//!   `--output-format stream-json` / `--input-format stream-json` mode,
//!   including the bidirectional control channel.

pub mod api;
pub mod sdk;

pub use api::*;

/// A fresh random identifier (UUID v4, hyphenated).
pub fn new_uuid() -> String {
    uuid::Uuid::new_v4().to_string()
}

/// Who started this process, from `KODACT_ENTRYPOINT` (an IDE sets
/// `kodact-vscode`): stamped on transcript rows and on the endpoint user agent.
/// `None` when unset or not a short lowercase tag (`[a-z0-9-]`, at most 32), so
/// the variable can't put arbitrary text into a header.
pub fn entrypoint() -> Option<String> {
    entrypoint_from(std::env::var("KODACT_ENTRYPOINT").ok().as_deref())
}

/// [`entrypoint`], from a given value.
pub fn entrypoint_from(v: Option<&str>) -> Option<String> {
    let v = v?.trim();
    let ok =
        !v.is_empty() && v.len() <= 32 && v.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    ok.then(|| v.to_string())
}

#[cfg(test)]
mod entrypoint_tests {
    use super::entrypoint_from;

    #[test]
    fn entrypoint_accepts_only_short_tags() {
        assert_eq!(entrypoint_from(Some("kodact-vscode")).as_deref(), Some("kodact-vscode"));
        assert_eq!(entrypoint_from(None), None);
        assert_eq!(entrypoint_from(Some("")), None);
        assert_eq!(entrypoint_from(Some("Bad Tag")), None);
        assert_eq!(entrypoint_from(Some("x\r\nInjected: 1")), None);
        assert_eq!(entrypoint_from(Some(&"a".repeat(33))), None);
    }
}
