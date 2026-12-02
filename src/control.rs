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

#[cfg(test)]
mod tests {
    use super::*;
    use belay_discovery::ServerStatus;

    const OLD: &str = r#"{"ui":"http://127.0.0.1:1","content":"http://127.0.0.1:2","ui_port":1,"content_port":2}"#;

    fn status() -> Status {
        serde_json::from_str(OLD).unwrap()
    }

    #[test]
    fn an_old_reply_without_version_or_pid_still_parses() {
        let got: ServerStatus<Status> = serde_json::from_str(OLD).unwrap();
        assert_eq!(got.app, status());
        assert_eq!((got.version, got.pid), (None, None));
    }

    #[test]
    fn the_new_reply_is_the_old_shape_plus_version_and_pid() {
        let new = serde_json::to_string(&ServerStatus::current("9.9.9", status())).unwrap();
        // An old client reads only the app fields and ignores the rest.
        assert_eq!(serde_json::from_str::<Status>(&new).unwrap(), status());
        let v: serde_json::Value = serde_json::from_str(&new).unwrap();
        assert_eq!(v["version"], "9.9.9");
        assert!(v["pid"].is_u64());
    }

    #[test]
    fn text_is_the_two_line_form() {
        assert_eq!(
            status().text(),
            "ui       http://127.0.0.1:1\ncontent  http://127.0.0.1:2\n"
        );
    }
}
