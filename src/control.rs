//! What `cairn serve` tells a CLI about itself (ADR 0009).
//!
//! The socket, the lock and the one-line protocol belong to `belay_discovery`.
//! This module is only the app part of its `ServerStatus`: where the two
//! listeners are.

use belay_discovery::StatusText;
use serde::{Deserialize, Serialize};

/// Where a running server can be reached.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Status {
    /// Base URL of the review UI and API
    pub ui: String,
    /// Base URL of the untrusted-content origin
    pub content: String,
    pub ui_port: u16,
    pub content_port: u16,
}

impl StatusText for Status {
    fn text(&self) -> String {
        format!("ui       {}\ncontent  {}\n", self.ui, self.content)
    }
}

/// The tail that names the server holding a busy database, for the refusal of
/// a second `serve`. Belay words the refusal itself; this adds what only the
/// holder's own status has: its version, its UI URL and its process id. A
/// field the holder did not report reads `unknown`.
pub fn held_by(
    holder: &belay_discovery::ServerStatus<serde_json::Map<String, serde_json::Value>>,
) -> String {
    let at = holder
        .app
        .get("ui")
        .and_then(|ui| ui.as_str())
        .map(|ui| format!(" at {ui}"))
        .unwrap_or_default();
    format!(
        " (cairn {}{}, pid {})",
        or_unknown(holder.version.as_deref()),
        at,
        or_unknown(holder.pid),
    )
}

fn or_unknown(value: Option<impl ToString>) -> String {
    value.map_or_else(|| "unknown".to_owned(), |value| value.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    const OLD: &str = r#"{"ui":"http://127.0.0.1:1","content":"http://127.0.0.1:2","ui_port":1,"content_port":2}"#;

    fn status() -> Status {
        serde_json::from_str(OLD).unwrap()
    }

    #[test]
    fn text_is_the_two_line_form() {
        assert_eq!(
            status().text(),
            "ui       http://127.0.0.1:1\ncontent  http://127.0.0.1:2\n"
        );
    }

    type Holder = belay_discovery::ServerStatus<serde_json::Map<String, serde_json::Value>>;

    fn holder(json: serde_json::Value) -> Holder {
        serde_json::from_value(json).unwrap()
    }

    #[test]
    fn held_by_names_version_url_and_pid() {
        let holder = holder(serde_json::json!({
            "version": "9.9.9",
            "pid": 4242,
            "ui": "http://127.0.0.1:34241",
            "content": "http://127.0.0.1:34242",
        }));
        assert_eq!(
            held_by(&holder),
            " (cairn 9.9.9 at http://127.0.0.1:34241, pid 4242)",
        );
    }

    #[test]
    fn held_by_reads_a_missing_field_as_unknown() {
        let tail = held_by(&holder(serde_json::json!({})));
        assert_eq!(tail, " (cairn unknown, pid unknown)");
        assert!(!tail.contains(" at "), "{tail}");
    }
}
