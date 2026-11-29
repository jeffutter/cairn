//! File sets: reading a submitted path into files, and checking a file set
//! against its Kind (media-type allowlist, entry page, limits).

use std::fs;
use std::path::Path;

use crate::diagram::{self, Format};
use crate::error::Error;
use crate::kind::Kind;
use crate::limits;

/// A file as read from disk or stdin, before Kind checks.
pub struct RawFile {
    pub path: String,
    pub bytes: Vec<u8>,
}

/// What the caller submitted: one file (or stdin), or a directory.
pub struct Input {
    pub files: Vec<RawFile>,
    pub dir: bool,
}

/// A checked file ready to store.
pub struct FileInput {
    pub path: String,
    pub media_type: &'static str,
    pub bytes: Vec<u8>,
}

/// Is a Bundle-relative path safe to write under an output directory?
pub fn safe_path(p: &str) -> bool {
    !p.is_empty()
        && !p.contains(['\\', '\0'])
        && p.split('/').all(|c| !c.is_empty() && c != "." && c != "..")
}

/// Walk a directory. Symlinks are rejected, not followed. The file-count and
/// size limits are checked from metadata before any content is read.
pub fn read_dir(root: &Path) -> Result<Input, Error> {
    let mut found: Vec<(String, std::path::PathBuf)> = Vec::new();
    let mut total: u64 = 0;
    let mut stack = vec![(root.to_path_buf(), String::new())];
    while let Some((dir, prefix)) = stack.pop() {
        let io = |e: std::io::Error| Error::Usage(format!("cannot read {}: {e}", dir.display()));
        for entry in fs::read_dir(&dir).map_err(io)? {
            let entry = entry.map_err(io)?;
            let name = entry.file_name().into_string().map_err(|n| {
                Error::Rejected(format!("non-UTF-8 file name {n:?} in {}", dir.display()))
            })?;
            let rel = format!("{prefix}{name}");
            let meta = fs::symlink_metadata(entry.path()).map_err(io)?;
            if meta.file_type().is_symlink() {
                return Err(Error::Rejected(format!("symlink {rel:?} is not allowed")));
            } else if meta.is_dir() {
                stack.push((entry.path(), format!("{rel}/")));
            } else if meta.is_file() {
                limits::check_file(meta.len())?;
                total += meta.len();
                limits::check_revision(total)?;
                found.push((rel, entry.path()));
                limits::check_bundle_files(found.len())?;
            } else {
                return Err(Error::Rejected(format!("{rel:?} is not a regular file")));
            }
        }
    }
    found.sort();
    let mut files = Vec::with_capacity(found.len());
    for (path, full) in found {
        let bytes = fs::read(&full)
            .map_err(|e| Error::Usage(format!("cannot read {}: {e}", full.display())))?;
        files.push(RawFile { path, bytes });
    }
    Ok(Input { files, dir: true })
}

/// Check a submitted file set against the Kind and turn it into storable
/// files. `single_path` is where a lone markdown file is stored (the artifact
/// name on submit, the previous path on edit). `format` is required for a
/// diagram and rejected for every other Kind. A diagram is checked here
/// (Mermaid is rendered, SVG parsed), so a bad one never reaches storage.
///
/// This is the one place that decides what gets stored, so it is also where
/// audio is converted: every transport reaches it through `artifact::submit`
/// or `artifact::edit`. The size checks therefore run on the bytes cairn
/// keeps, not on what was uploaded.
pub fn prepare(
    kind: Kind,
    format: Option<Format>,
    input: Input,
    single_path: &str,
) -> Result<Vec<FileInput>, Error> {
    let Input { mut files, dir } = input;
    limits::check_bundle_files(files.len())?;
    match (kind, format) {
        (Kind::Diagram, None) => {
            return Err(Error::Rejected(
                "a diagram needs --format mermaid or --format svg".into(),
            ));
        }
        (Kind::Diagram, Some(_)) => {}
        (_, Some(_)) => {
            return Err(Error::Rejected(format!(
                "--format is for diagrams, not {}",
                kind.as_str()
            )));
        }
        (_, None) => {}
    }
    match kind {
        Kind::Html => {
            if !dir && files.len() == 1 {
                files[0].path = "index.html".into();
            }
        }
        Kind::Markdown | Kind::Image | Kind::Diagram | Kind::Audio => {
            if dir || files.len() != 1 {
                return Err(Error::Rejected(format!(
                    "a {} Artifact is a single file, not a directory",
                    kind.as_str()
                )));
            }
            if kind != Kind::Image {
                files[0].path = single_path.into();
            }
        }
    }
    // Audio is turned into its stored Ogg Opus file before any size check, so
    // the loop below sees only real files with no Kind-specific branch.
    if kind == Kind::Audio {
        let f = files.pop().expect("checked to be exactly one file");
        files.push(convert_audio(f)?);
    }
    let mut total: u64 = 0;
    let mut out: Vec<FileInput> = Vec::with_capacity(files.len());
    for f in files {
        if !safe_path(&f.path) {
            return Err(Error::Rejected(format!("unsafe file path {:?}", f.path)));
        }
        if out.iter().any(|o| o.path == f.path) {
            return Err(Error::Rejected(format!("duplicate file path {:?}", f.path)));
        }
        limits::check_file(f.bytes.len() as u64)?;
        total += f.bytes.len() as u64;
        limits::check_revision(total)?;
        let media_type = match format {
            Some(fmt) => {
                diagram::validate(fmt, &f.bytes)?;
                fmt.media_type()
            }
            None => kind.media_type(&f.path)?,
        };
        out.push(FileInput {
            media_type,
            path: f.path,
            bytes: f.bytes,
        });
    }
    if kind == Kind::Html && !out.iter().any(|f| f.path == "index.html") {
        return Err(Error::Rejected(
            "an html Bundle needs an index.html entry page at its root".into(),
        ));
    }
    Ok(out)
}

/// Decode one submitted audio file into the Ogg Opus file cairn stores
/// (ADR 0010 pipeline). The input cap is checked here rather than at the
/// door, so a CLI submit and an HTTP upload are refused with one message.
fn convert_audio(f: RawFile) -> Result<RawFile, Error> {
    limits::check_audio_input(f.bytes.len() as u64)?;
    let bytes = crate::audio::convert(&f.bytes, &crate::audio::Options::default())?;
    Ok(RawFile {
        path: ogg_path(&f.path),
        bytes,
    })
}

/// The stored path for audio: the given path with its extension replaced by
/// `.ogg`, whichever container came in. Keeping the name stable across
/// Revisions matters on edit, where it is read back from the previous
/// Revision (`artifact::EditPlan`).
fn ogg_path(path: &str) -> String {
    let (dir, file) = match path.rsplit_once('/') {
        Some((d, f)) => (Some(d), f),
        None => (None, path),
    };
    // A dot at position 0 starts a hidden name, not an extension.
    let stem = match file.rfind('.') {
        Some(0) | None => file,
        Some(i) => &file[..i],
    };
    match dir {
        Some(d) => format!("{d}/{stem}.ogg"),
        None => format!("{stem}.ogg"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raw(path: &str, b: &str) -> RawFile {
        RawFile {
            path: path.into(),
            bytes: b.as_bytes().to_vec(),
        }
    }

    #[test]
    fn safe_paths() {
        for ok in ["a", "a/b.js", "x.y/z"] {
            assert!(safe_path(ok), "{ok}");
        }
        for bad in ["", "/a", "a//b", "../a", "a/..", "./a", "a\\b", "a/"] {
            assert!(!safe_path(bad), "{bad}");
        }
    }

    #[test]
    fn single_html_becomes_index() {
        let files = prepare(
            Kind::Html,
            None,
            Input {
                files: vec![raw("page.html", "<p>")],
                dir: false,
            },
            "page.html",
        )
        .unwrap();
        assert_eq!(files[0].path, "index.html");
        assert_eq!(files[0].media_type, "text/html");
    }

    #[test]
    fn directory_without_entry_page_is_rejected() {
        let e = prepare(
            Kind::Html,
            None,
            Input {
                files: vec![raw("page.html", "<p>")],
                dir: true,
            },
            "x",
        )
        .err()
        .unwrap();
        assert_eq!(e.exit_code(), 4);
        assert!(e.to_string().contains("index.html"));
    }

    #[test]
    fn markdown_directory_is_rejected() {
        let e = prepare(
            Kind::Markdown,
            None,
            Input {
                files: vec![raw("a.md", "x")],
                dir: true,
            },
            "a.md",
        )
        .err()
        .unwrap();
        assert_eq!(e.exit_code(), 4);
    }

    fn one(path: &str, bytes: Vec<u8>) -> Input {
        Input {
            files: vec![RawFile {
                path: path.into(),
                bytes,
            }],
            dir: false,
        }
    }

    #[test]
    fn audio_is_stored_as_one_ogg_file() {
        let wav = crate::audio::sine_wav(48_000, 2, 1.0);
        let files = prepare(
            Kind::Audio,
            None,
            one("recording.wav", wav.clone()),
            "recording.wav",
        )
        .unwrap();
        assert_eq!(files.len(), 1);
        // The submitted extension never survives: what is stored is Ogg (CAI-4#8).
        assert_eq!(files[0].path, "recording.ogg");
        assert_eq!(files[0].media_type, "audio/ogg; codecs=opus");
        assert_ne!(files[0].bytes.len(), wav.len());
        assert!(files[0].bytes.starts_with(b"OggS"), "not an Ogg stream");
        assert!(
            (files[0].bytes.len() as u64) < wav.len() as u64,
            "conversion did not shrink the clip"
        );
    }

    #[test]
    fn audio_input_above_the_per_file_limit_is_accepted() {
        // 11 MiB of PCM, over MAX_FILE_BYTES but well inside the input cap.
        // Before CAI-4 this failed in read_input on the submitted size.
        let secs = 11.0 * 1024.0 * 1024.0 / (48_000.0 * 2.0 * 2.0);
        let wav = crate::audio::sine_wav(48_000, 2, secs);
        assert!(wav.len() as u64 > limits::MAX_FILE_BYTES);
        let files = prepare(Kind::Audio, None, one("big.wav", wav), "big.wav").unwrap();
        assert_eq!(files[0].path, "big.ogg");
        assert!((files[0].bytes.len() as u64) <= limits::MAX_FILE_BYTES);
    }

    #[test]
    fn audio_input_above_the_cap_names_the_cap() {
        // Nothing decodes here, so the bytes only have to be long enough.
        let big = vec![0u8; limits::MAX_AUDIO_INPUT_BYTES as usize + 1];
        let e = prepare(Kind::Audio, None, one("huge.wav", big), "huge.wav")
            .err()
            .unwrap();
        assert_eq!(e.exit_code(), 4);
        let msg = e.to_string();
        assert!(msg.contains("100 MiB"), "{msg}");
        assert!(
            msg.contains(&(limits::MAX_AUDIO_INPUT_BYTES + 1).to_string()),
            "{msg}"
        );
    }

    #[test]
    fn opus_input_is_converted_like_other_inputs() {
        // cairn's own output can be fed back in (CAI-14): the stored file is one
        // Ogg Opus clip under the same name, with cairn's tags rather than the
        // round-tripped stream's.
        let opus = crate::audio::convert(
            &crate::audio::sine_wav(48_000, 2, 0.5),
            &crate::audio::Options::default(),
        )
        .unwrap();
        let files = prepare(Kind::Audio, None, one("again.ogg", opus), "again.ogg").unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].path, "again.ogg");
        assert_eq!(files[0].media_type, "audio/ogg; codecs=opus");
        assert!(files[0].bytes.starts_with(b"OggS"), "not an Ogg stream");
    }

    #[test]
    fn undecodable_audio_is_rejected() {
        let e = prepare(
            Kind::Audio,
            None,
            one("bad.wav", b"not audio".to_vec()),
            "bad.wav",
        )
        .err()
        .unwrap();
        assert_eq!(e.exit_code(), 4);
    }

    #[test]
    fn audio_directory_is_rejected() {
        let e = prepare(
            Kind::Audio,
            None,
            Input {
                files: vec![raw("a.wav", "x")],
                dir: true,
            },
            "a.wav",
        )
        .err()
        .unwrap();
        assert_eq!(e.exit_code(), 4);
        assert!(e.to_string().contains("single file"));
    }

    #[test]
    fn ogg_paths_keep_the_name_and_the_directory() {
        for (from, want) in [
            ("recording.wav", "recording.ogg"),
            ("recording.MP3", "recording.ogg"),
            ("a/b.flac", "a/b.ogg"),
            ("noext", "noext.ogg"),
            ("a/x", "a/x.ogg"),
            (".hidden", ".hidden.ogg"),
            ("tone.ogg", "tone.ogg"),
        ] {
            assert_eq!(ogg_path(from), want, "{from}");
        }
    }
}
