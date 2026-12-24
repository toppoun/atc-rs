//! What the debugged program wrote last, for the details.
//!
//! Only the end of each stream is shown. A detail document with more than 64 KiB or 2,048 lines is
//! measured in the background, once for every change, and the scrollbar waits for that; a program
//! that goes on writing would keep it waiting. The limits here leave room for the input and the
//! expected output.

use std::time::{Duration, Instant};

use super::debug_hub::{Followed, RunKey};
use crate::debugger::{OutputChunk, Stream};

/// How often the output is looked at while it is shown.
const INTERVAL: Duration = Duration::from_millis(100);

/// The most that is shown of one stream, as it is shown: a byte that is no text counts as the
/// character in its place.
const MAX_BYTES: usize = 24 * 1024;
const MAX_LINES: usize = 800;

/// The first line when there was something before the rest.
const CUT: &str = "(earlier output is not shown)";

#[derive(Debug, Default)]
pub(super) struct DebugOutput {
    /// The run that wrote it.
    run: Option<RunKey>,
    read_at: Option<Instant>,
    stdout: Shown,
    stderr: Shown,
}

#[derive(Debug, Default)]
struct Shown {
    text: String,
    /// How much there was, how much was not kept, and whether nothing follows.
    seen: Option<(usize, u64, bool)>,
}

impl DebugOutput {
    /// What was read of `run`. Another run never gets it.
    pub(super) fn of(&self, run: RunKey) -> Option<(&str, &str)> {
        (self.run == Some(run)).then_some((self.stdout.text.as_str(), self.stderr.text.as_str()))
    }

    /// Reads the end of what the last run of `followed` wrote, if it is time to. While `later`, what
    /// is there of this run stays as it is. Returns whether the texts changed.
    pub(super) fn update(
        &mut self,
        followed: Option<&Followed>,
        now: Instant,
        later: bool,
    ) -> bool {
        let run = followed.and_then(Followed::run);
        let (Some(followed), Some(_)) = (followed, run) else {
            let had = self.run.is_some();
            *self = Self::default();
            return had;
        };
        let other = self.run != run;
        if other {
            *self = Self {
                run,
                ..Self::default()
            };
        } else if later
            || (self.read_at).is_some_and(|last| now.saturating_duration_since(last) < INTERVAL)
        {
            return false;
        }
        self.read_at = Some(now);
        let stdout = self.stdout.update(followed, Stream::Stdout);
        let stderr = self.stderr.update(followed, Stream::Stderr);
        other || stdout || stderr
    }
}

impl Shown {
    fn update(&mut self, followed: &Followed, stream: Stream) -> bool {
        // Only how much there is.
        let Some(end) = followed.output(stream, usize::MAX, 0) else {
            return false;
        };
        let seen = (end.next, end.dropped, end.state.is_final());
        if self.seen == Some(seen) {
            return false;
        }
        self.seen = Some(seen);
        // What was added since then is there the next time.
        let start = end.next.saturating_sub(MAX_BYTES);
        let Some(chunk) = followed.output(stream, start, end.next - start) else {
            return false;
        };
        let text = shown(&chunk, start == 0);
        let changed = text != self.text;
        self.text = text;
        changed
    }
}

/// The text of a chunk that ends where the output ends for now. `whole` tells that it also begins
/// there.
fn shown(chunk: &OutputChunk, whole: bool) -> String {
    let bytes = if chunk.state.is_final() {
        &chunk.bytes
    } else {
        without_partial_end(&chunk.bytes)
    };
    let bytes = if whole {
        bytes
    } else {
        without_partial_start(bytes)
    };
    let text = String::from_utf8_lossy(bytes).replace("\r\n", "\n");
    let (end, cut) = last_lines(&text, whole);
    let mut shown = String::with_capacity(end.len() + CUT.len() + 1);
    if cut {
        shown.push_str(CUT);
        shown.push('\n');
    }
    shown.push_str(end);
    if chunk.dropped > 0 {
        if !shown.is_empty() && !shown.ends_with('\n') {
            shown.push('\n');
        }
        shown.push_str(&format!(
            "({} more bytes were not kept, so they cannot be shown)",
            chunk.dropped
        ));
    }
    shown
}

/// The end of `text` that is within the limits, and whether something is before it. It begins with a
/// line, unless the last line alone is longer than that. `whole` tells that `text` does.
fn last_lines(text: &str, whole: bool) -> (&str, bool) {
    let mut start = text.len().saturating_sub(MAX_BYTES);
    while !text.is_char_boundary(start) {
        start += 1;
    }
    let body = text.strip_suffix('\n').unwrap_or(text);
    if let Some((line, _)) = body.rmatch_indices('\n').nth(MAX_LINES - 1) {
        start = start.max(line + 1);
    }
    if start == 0 && whole {
        return (text, false);
    }
    let begins_a_line = text[..start].ends_with('\n');
    if !begins_a_line
        && let Some(line) = text[start..].find('\n')
        && start + line + 1 < text.len()
    {
        start += line + 1;
    }
    (&text[start..], true)
}

/// Without the first bytes of a character, or of the end of a line, whose others did not arrive yet.
fn without_partial_end(bytes: &[u8]) -> &[u8] {
    let bytes = bytes.strip_suffix(b"\r").unwrap_or(bytes);
    // A character has at most four bytes.
    for length in 1..=bytes.len().min(3) {
        let (rest, end) = bytes.split_at(bytes.len() - length);
        if let Err(error) = std::str::from_utf8(end)
            && error.valid_up_to() == 0
            && error.error_len().is_none()
        {
            return rest;
        }
    }
    bytes
}

/// Without the last bytes of a character that began before.
fn without_partial_start(bytes: &[u8]) -> &[u8] {
    let partial = (bytes.iter().take(3))
        .take_while(|byte| **byte & 0b1100_0000 == 0b1000_0000)
        .count();
    &bytes[partial..]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::debugger::StreamState;

    fn chunk(bytes: &[u8], state: StreamState) -> OutputChunk {
        OutputChunk {
            bytes: bytes.to_vec(),
            next: bytes.len(),
            state,
            dropped: 0,
        }
    }

    fn ended(bytes: &[u8], whole: bool) -> String {
        shown(&chunk(bytes, StreamState::Ended), whole)
    }

    #[test]
    fn a_short_output_is_shown_as_it_is() {
        for text in ["", "7", "7\n", "\n", "a\n\nb\n", "\u{754c}\n"] {
            assert_eq!(ended(text.as_bytes(), true), text);
        }
        assert_eq!(ended(b"1\r\n2\r\n", true), "1\n2\n");
    }

    #[test]
    fn only_the_last_lines_are_shown_and_that_is_told() {
        let lines = |range: std::ops::RangeInclusive<usize>| {
            range.map(|line| format!("{line}\n")).collect::<String>()
        };
        assert_eq!(ended(lines(1..=800).as_bytes(), true), lines(1..=800));
        assert_eq!(
            ended(lines(1..=801).as_bytes(), true),
            format!("{CUT}\n{}", lines(2..=801))
        );
        // The last line without its end is one as well.
        let open = lines(1..=801);
        assert_eq!(
            ended(open.trim_end().as_bytes(), true),
            format!("{CUT}\n{}", lines(2..=801).trim_end())
        );
        // A part that begins somewhere: its first line may not be whole.
        assert_eq!(ended(b"34\n5\n", false), format!("{CUT}\n5\n"));
    }

    #[test]
    fn long_output_is_cut_at_a_line_and_never_within_a_character() {
        let line = format!("{}\n", "x".repeat(1023));
        assert_eq!(ended(line.repeat(24).as_bytes(), true), line.repeat(24));
        assert_eq!(
            ended(line.repeat(25).as_bytes(), true),
            format!("{CUT}\n{}", line.repeat(24))
        );
        // One byte more, and the line that is not whole goes.
        let more = format!("{}!", line.repeat(25));
        let text = ended(more.as_bytes(), true);
        assert_eq!(text, format!("{CUT}\n{}!", line.repeat(23)));

        // One line that is too long begins within it, with a whole character.
        for end in ["", "\n"] {
            let text = ended(format!("a{}{end}", "界".repeat(9000)).as_bytes(), true);
            let rest = text.strip_prefix(&format!("{CUT}\n")).unwrap();
            assert!(rest.len() <= MAX_BYTES && rest.len() > MAX_BYTES - 3);
            assert!(rest.trim_end().chars().all(|character| character == '界'));
        }
    }

    /// Bytes that are no text need more room on the screen than in the program's output.
    #[test]
    fn bytes_that_are_no_text_count_as_they_are_shown() {
        let text = ended(&[0xff; MAX_BYTES], false);
        let rest = text.strip_prefix(&format!("{CUT}\n")).unwrap();
        assert_eq!(rest.len(), MAX_BYTES);
        assert!(rest.chars().all(|character| character == '\u{fffd}'));
    }

    #[test]
    fn what_has_not_arrived_yet_is_not_shown_as_broken() {
        let open = |bytes: &[u8]| shown(&chunk(bytes, StreamState::Connected), true);
        let character = "🙂".as_bytes();
        for length in 1..4 {
            let bytes = [b"ab", &character[..length]].concat();
            assert_eq!(open(&bytes), "ab");
            assert_eq!(ended(&bytes, true), "ab\u{fffd}");
        }
        assert_eq!(open(character), "🙂");
        assert_eq!(open("界".as_bytes()), "界");
        assert_eq!(open(b"ab\xff"), "ab\u{fffd}");
        assert_eq!(open(b"1\r"), "1");
        assert_eq!(open(b"1\r\n"), "1\n");

        // And a part that begins within a character.
        for length in 1..4 {
            let bytes = [&character[length..], b"b"].concat();
            assert_eq!(ended(&bytes, false), format!("{CUT}\nb"));
        }
    }

    #[test]
    fn what_was_not_kept_is_told() {
        for (bytes, text) in [("1\n", "1\n"), ("1", "1\n"), ("", "")] {
            let mut chunk = chunk(bytes.as_bytes(), StreamState::Connected);
            chunk.dropped = 5;
            assert_eq!(
                shown(&chunk, true),
                format!("{text}(5 more bytes were not kept, so they cannot be shown)")
            );
        }
    }
}
