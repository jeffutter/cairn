//! Artifact Kind and its inference from a file extension.

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::error::Error;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Markdown,
    Html,
    Image,
    Diagram,
    Audio,
}

impl Kind {
    /// Every variant, so the filter list and round-trip tests cannot drift from the enum.
    pub const ALL: [Kind; 5] = [
        Kind::Markdown,
        Kind::Html,
        Kind::Image,
        Kind::Diagram,
        Kind::Audio,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Markdown => "markdown",
            Kind::Html => "html",
            Kind::Image => "image",
            Kind::Diagram => "diagram",
            Kind::Audio => "audio",
        }
    }

    /// The Kind named by its stored `as_str` form.
    pub fn parse(s: &str) -> Result<Kind, Error> {
        match s {
            "markdown" => Ok(Kind::Markdown),
            "html" => Ok(Kind::Html),
            "image" => Ok(Kind::Image),
            "diagram" => Ok(Kind::Diagram),
            "audio" => Ok(Kind::Audio),
            other => Err(Error::Unexpected(format!("unknown stored kind {other:?}"))),
        }
    }

    /// Whether a markdown Artifact may embed one of this Kind. The embedding
    /// page picks the element from the Kind, so both the submit check and the
    /// renderer read this one list.
    pub fn embeddable(self) -> bool {
        matches!(self, Kind::Image | Kind::Diagram | Kind::Audio)
    }

    /// Media type for one file of this Kind, from an allowlist keyed by the
    /// file's extension. Never sniffed from content.
    pub fn media_type(self, path: &str) -> Result<&'static str, Error> {
        let ext = Path::new(path)
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase)
            .unwrap_or_default();
        let found = match self {
            Kind::Markdown => Some("text/markdown"),
            Kind::Image => image_type(&ext),
            Kind::Html => match ext.as_str() {
                "html" => Some("text/html"),
                "css" => Some("text/css"),
                "js" => Some("text/javascript"),
                "json" => Some("application/json"),
                "txt" => Some("text/plain"),
                "svg" => Some("image/svg+xml"),
                "ico" => Some("image/x-icon"),
                "woff2" => Some("font/woff2"),
                "woff" => Some("font/woff"),
                _ => image_type(&ext),
            },
            // A diagram's media type comes from its Format, not its extension.
            Kind::Diagram => {
                return Err(Error::Unexpected(
                    "diagram media type is decided by its format".into(),
                ));
            }
            // An audio Artifact always holds converted Ogg Opus (CAI-4), so
            // only an Ogg extension describes a stored file. ADR 0010 fixes
            // the Content-Type as `codecs=opus`: naming vorbis breaks Safari.
            Kind::Audio => match ext.as_str() {
                "ogg" | "oga" => Some("audio/ogg; codecs=opus"),
                _ => None,
            },
        };
        found.ok_or_else(|| {
            Error::Rejected(format!(
                "{path:?}: media type for extension {ext:?} is not allowed in a {} Artifact",
                self.as_str()
            ))
        })
    }
}

fn image_type(ext: &str) -> Option<&'static str> {
    match ext {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "gif" => Some("image/gif"),
        "webp" => Some("image/webp"),
        _ => None,
    }
}

/// An explicit `--kind` wins; otherwise infer from the extension. Never sniffed.
pub fn infer(path: &str, explicit: Option<Kind>) -> Result<Kind, Error> {
    if let Some(k) = explicit {
        return Ok(k);
    }
    let ext = Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    match ext.as_deref() {
        Some("md") => Ok(Kind::Markdown),
        Some("html") => Ok(Kind::Html),
        Some("png" | "jpg" | "jpeg" | "gif" | "webp") => Ok(Kind::Image),
        Some("mmd") => Ok(Kind::Diagram),
        // Inputs cairn can decode (CAI-4#1, CAI-14). `.m4a` and `.aac` are not
        // here on purpose: the ISO-BMFF/AAC demuxer is off in Cargo, so they keep
        // failing inference. An `.opus` file is stored as `.ogg`, never under its
        // own name, so `Kind::Audio::media_type` does not accept `opus`.
        Some("wav" | "mp3" | "flac" | "ogg" | "oga" | "opus") => Ok(Kind::Audio),
        Some("svg") => Err(Error::Rejected(
            "`.svg` is ambiguous: pass --kind diagram --format svg".into(),
        )),
        _ => Err(Error::Rejected(format!(
            "cannot infer a Kind from {path:?}: pass --kind"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn infers_from_extension() {
        assert_eq!(infer("a/b.md", None).unwrap(), Kind::Markdown);
        assert_eq!(infer("x.PNG", None).unwrap(), Kind::Image);
        assert_eq!(infer("x.mmd", None).unwrap(), Kind::Diagram);
        assert_eq!(infer("x.html", None).unwrap(), Kind::Html);
        for name in [
            "x.wav", "x.mp3", "x.flac", "x.ogg", "x.oga", "x.opus", "X.WAV",
        ] {
            assert_eq!(infer(name, None).unwrap(), Kind::Audio, "{name}");
        }
        assert_eq!(infer("x.svg", None).unwrap_err().exit_code(), 4);
        assert_eq!(infer("x.txt", None).unwrap_err().exit_code(), 4);
        // Refused inputs stay refused (CAI-4 scope call).
        for name in ["x.m4a", "x.aac"] {
            let e = infer(name, None).unwrap_err();
            assert_eq!(e.exit_code(), 4, "{name}");
            assert!(e.to_string().contains("cannot infer"), "{name}: {e}");
        }
        assert_eq!(
            infer("x.txt", Some(Kind::Markdown)).unwrap(),
            Kind::Markdown
        );
    }

    #[test]
    fn media_types_follow_the_per_kind_allowlist() {
        assert_eq!(Kind::Markdown.media_type("a.md").unwrap(), "text/markdown");
        assert_eq!(Kind::Image.media_type("a.JPEG").unwrap(), "image/jpeg");
        assert_eq!(
            Kind::Html.media_type("s/app.js").unwrap(),
            "text/javascript"
        );
        assert_eq!(Kind::Html.media_type("a.webp").unwrap(), "image/webp");
        assert_eq!(
            Kind::Audio.media_type("a.ogg").unwrap(),
            "audio/ogg; codecs=opus"
        );
        assert_eq!(
            Kind::Audio.media_type("dir/a.OGA").unwrap(),
            "audio/ogg; codecs=opus"
        );
        for (k, p) in [
            (Kind::Image, "a.svg"),
            (Kind::Image, "a.html"),
            (Kind::Html, "x.exe"),
            (Kind::Html, "noext"),
            // A stored audio file is always Ogg; a decoded input never is. An
            // `.opus` submit is renamed to `.ogg` by `bundle::ogg_path` before
            // the media type is computed, so `opus` stays out of the allowlist.
            (Kind::Audio, "a.wav"),
            (Kind::Audio, "a.mp3"),
            (Kind::Audio, "a.opus"),
        ] {
            assert_eq!(k.media_type(p).unwrap_err().exit_code(), 4, "{p}");
        }
    }

    #[test]
    fn all_kinds_round_trip_through_parse() {
        for k in Kind::ALL {
            assert_eq!(
                Kind::parse(k.as_str()).unwrap(),
                k,
                "round-trip failed for {k:?}"
            );
        }
        assert!(Kind::parse("nope").is_err());
    }
}
