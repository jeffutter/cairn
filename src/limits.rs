//! Hard-coded storage limits (docs/data-model.md "Limits").

use crate::error::Error;

pub const MAX_FILE_BYTES: u64 = 10 * 1024 * 1024;
pub const MAX_REVISION_BYTES: u64 = 25 * 1024 * 1024;
pub const MAX_COMMENT_BYTES: u64 = 64 * 1024;
pub const MAX_BUNDLE_FILES: usize = 200;

/// Maximum channel count for an input audio stream before rejection.
pub const MAX_AUDIO_CHANNELS: usize = 8;
/// Maximum declared sample rate (Hz) for an input audio stream before rejection.
pub const MAX_AUDIO_SAMPLE_RATE: u32 = 384_000;

// Sizing arithmetic for audio stored clips (ADR 0010):
// storable seconds ≈ MAX_FILE_BYTES * 8 / bitrate_bps.
// At 64 kbps that is about 21 minutes; at 96 kbps about 14.5 minutes;
// at 128 kbps about 10.9 minutes. The bitrate knob sets how long a clip
// cairn will hold, so there is no separate duration constant.
// Peak RSS during conversion no longer scales with clip length (CAI-11 streaming
// pipeline), so the 512 MiB ADR 0010 budget holds for any input inside MAX_FILE_BYTES.

/// Reject implausible audio geometry before any allocation from it.
pub fn check_audio_geometry(rate_hz: u32, channels: usize) -> Result<(), Error> {
    if channels > MAX_AUDIO_CHANNELS {
        return Err(Error::Rejected(format!(
            "{channels} channels, over the limit of {MAX_AUDIO_CHANNELS} channels"
        )));
    }
    if rate_hz > MAX_AUDIO_SAMPLE_RATE {
        return Err(Error::Rejected(format!(
            "sample rate {rate_hz} Hz, over the limit of {MAX_AUDIO_SAMPLE_RATE} Hz"
        )));
    }
    Ok(())
}

pub fn check_file(size: u64) -> Result<(), Error> {
    if size > MAX_FILE_BYTES {
        return Err(Error::Rejected(format!(
            "file is {size} bytes, over the per-file limit of 10 MiB ({MAX_FILE_BYTES} bytes)"
        )));
    }
    Ok(())
}

pub fn check_revision(total: u64) -> Result<(), Error> {
    if total > MAX_REVISION_BYTES {
        return Err(Error::Rejected(format!(
            "revision is {total} bytes, over the per-Revision limit of 25 MiB ({MAX_REVISION_BYTES} bytes)"
        )));
    }
    Ok(())
}

pub fn check_bundle_files(n: usize) -> Result<(), Error> {
    if n > MAX_BUNDLE_FILES {
        return Err(Error::Rejected(format!(
            "{n} files, over the limit of {MAX_BUNDLE_FILES} files per Bundle"
        )));
    }
    Ok(())
}

pub fn check_comment(size: u64) -> Result<(), Error> {
    if size > MAX_COMMENT_BYTES {
        return Err(Error::Rejected(format!(
            "comment is {size} bytes, over the per-Comment limit of 64 KiB ({MAX_COMMENT_BYTES} bytes)"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_the_limit() {
        assert!(check_file(MAX_FILE_BYTES).is_ok());
        let e = check_file(MAX_FILE_BYTES + 1).unwrap_err();
        assert_eq!(e.exit_code(), 4);
        assert!(e.to_string().contains("10 MiB"));
    }

    #[test]
    fn names_the_revision_limit() {
        assert!(check_revision(MAX_REVISION_BYTES).is_ok());
        let e = check_revision(MAX_REVISION_BYTES + 1).unwrap_err();
        assert_eq!(e.exit_code(), 4);
        assert!(e.to_string().contains("25 MiB"));
    }
}
