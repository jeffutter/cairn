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
}
