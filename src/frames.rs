//! CD timing: 75 frames (sectors) per second, 588 stereo samples per frame.

pub const FRAMES_PER_SECOND: i64 = 75;
pub const SAMPLES_PER_FRAME: i64 = 588;
/// 16-bit values per frame, both channels.
pub const WORDS_PER_FRAME: i64 = SAMPLES_PER_FRAME * 2;
pub const BYTES_PER_FRAME: i64 = SAMPLES_PER_FRAME * 4;

/// Parse `MM:SS:FF`, or a plain number of frames.
pub fn msf_to_frames(msf: &str) -> Option<i64> {
    let msf = msf.trim();
    if !msf.contains(':') {
        return msf.parse().ok();
    }
    let parts: Option<Vec<i64>> = msf.split(':').map(|p| p.trim().parse().ok()).collect();
    match parts?.as_slice() {
        [m, s, f] => Some((m * 60 + s) * FRAMES_PER_SECOND + f),
        _ => None,
    }
}

/// Format as `MM:SS:FF`.
pub fn frames_to_msf(frames: i64) -> String {
    let seconds = frames / FRAMES_PER_SECOND;
    format!("{:02}:{:02}:{:02}", seconds / 60, seconds % 60, frames % FRAMES_PER_SECOND)
}

/// Format as `HH:MM:SS.FF`, the way cd-paranoia wants its spans.
pub fn frames_to_hmsf(frames: i64) -> String {
    let seconds = frames / FRAMES_PER_SECOND;
    format!(
        "{:02}:{:02}:{:02}.{:02}",
        seconds / 3600,
        seconds / 60 % 60,
        seconds % 60,
        frames % FRAMES_PER_SECOND
    )
}

/// Format milliseconds as `HH:MM:SS.mmm`.
pub fn format_time(milliseconds: i64) -> String {
    let sign = if milliseconds < 0 { "- " } else { "" };
    let ms = milliseconds.abs();
    format!("{sign}{:02}:{:02}:{:02}.{:03}", ms / 3_600_000, ms / 60_000 % 60, ms / 1000 % 60, ms % 1000)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_between_frames_and_text() {
        assert_eq!(frames_to_hmsf(123456), "00:27:26.06");
        assert_eq!(frames_to_msf(123456), "27:26:06");
        assert_eq!(msf_to_frames("27:26:06"), Some(123456));
        assert_eq!(msf_to_frames("0"), Some(0));
        assert_eq!(msf_to_frames("nonsense"), None);
    }

    #[test]
    fn formats_durations() {
        assert_eq!(format_time(7_202_000), "02:00:02.000");
        assert_eq!(format_time(2_761_413), "00:46:01.413");
    }
}
