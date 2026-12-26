//! The bottom line while something is debugged: what is told there at the left, the keys at the
//! right, and what gives way when there is no room for both.

use super::*;
use crate::atcoder::submission_tracking::{SubmissionResult, SubmissionStatus, Verdict};
use crate::tui::submission::{
    SubmissionDisplayState, SubmissionHistoryEntry, SubmissionKey, SubmissionViewState,
    TuiSubmissionAttemptState, TuiSubmissionState,
};
use time::{Date, Month, PlainDateTime, Time, UtcOffset};
use unicode_width::UnicodeWidthStr;

const NONE: &str = "No submissions yet";
/// The keys, from all of them to none.
const KEYS: [&str; 5] = [
    "Tab Switch   D Re-debug   Esc Stop   V Variables",
    "Tab Switch   Esc Stop   V Variables",
    "Tab Switch   Esc Stop",
    "Esc Stop",
    "",
];

impl Watch {
    /// Variables are there to be shown, as on Windows.
    fn with_keys() -> Self {
        let mut watch = Self::new();
        watch.world.has_values.set(true);
        watch.press(char('D'));
        watch.turn();
        watch.runs();
        watch.look();
        watch
    }

    /// The bottom line in `width` columns between the frame, with these submissions.
    fn line(&self, width: u16, history: &[SubmissionHistoryEntry]) -> String {
        let submissions = SubmissionViewState {
            problems: Vec::new(),
            history: history.to_vec(),
        };
        let mut terminal = Terminal::new(TestBackend::new(width, 2)).unwrap();
        terminal
            .draw(|frame| {
                view::render_footer(
                    frame,
                    frame.area(),
                    &self.app,
                    Some(&submissions),
                    false,
                    view::SubmissionAnimationPhase::default(),
                );
            })
            .unwrap();
        let buffer = terminal.backend().buffer();
        let mut line = String::new();
        let mut x = 0;
        while x < width {
            let symbol = buffer[(x, 1)].symbol();
            line.push_str(symbol);
            x += (symbol.width() as u16).max(1);
        }
        line
    }

    /// The same, divided into what stands before the keys and the keys.
    #[track_caller]
    fn parts(&self, width: u16, history: &[SubmissionHistoryEntry]) -> (String, &'static str) {
        let line = self.line(width, history);
        let keys = KEYS.into_iter().find(|keys| line.ends_with(keys)).unwrap();
        let left = &line[..line.len() - keys.len()];
        assert_eq!(line.width(), usize::from(width), "{line}");
        if !keys.is_empty() {
            assert!(left.ends_with("   "), "{line}");
        }
        for key in ["Tab Sw", "D Re-", "Esc", "V Var"] {
            assert!(!left.contains(key), "{line}");
        }
        (left.trim_end().to_owned(), keys)
    }
}

fn state(status: SubmissionStatus) -> SubmissionDisplayState {
    SubmissionDisplayState {
        current: Some(TuiSubmissionState::Status(status)),
        attempt: None,
    }
}

fn accepted() -> SubmissionDisplayState {
    let result = SubmissionResult::with_metrics(Verdict::Accepted, Some(31), Some(33_348));
    state(SubmissionStatus::Finished(result))
}

/// A submission of the problem B of `contest`.
fn entry(
    contest: &str,
    title: Option<&str>,
    state: SubmissionDisplayState,
) -> SubmissionHistoryEntry {
    let date = Date::from_calendar_date(2026, Month::September, 9).unwrap();
    let time = PlainDateTime::new(date, Time::from_hms(12, 20, 31).unwrap());
    SubmissionHistoryEntry {
        generation: 1,
        key: SubmissionKey::new(contest, format!("{contest}_b")),
        problem_index: "B".into(),
        problem_title: title.map(str::to_owned),
        language_label: "C++".into(),
        official_language_label: Some("C++23 (GCC 15.2.0)".into()),
        started_at: std::time::SystemTime::now(),
        submitted_at: Some(time.assume_offset(UtcOffset::from_hms(9, 0, 0).unwrap())),
        state,
    }
}

/// `D` is left out first, then `V`, then `Tab`, and `Esc` at last. The others keep their order.
#[test]
fn a_narrow_line_loses_the_keys_one_by_one() {
    let watch = Watch::with_keys();
    for width in 0..=200 {
        let (left, keys) = watch.parts(width, &[]);
        let expected = match width {
            69.. => KEYS[0],
            56.. => KEYS[1],
            42.. => KEYS[2],
            29.. => KEYS[3],
            _ => KEYS[4],
        };
        assert_eq!(keys, expected, "{width}");
        if keys.is_empty() {
            // Without the keys it is the line that is always there.
            assert_eq!(left, Watch::new().line(width, &[]).trim_end(), "{width}");
        } else {
            assert_eq!(left, NONE, "{width}");
        }
    }
    assert_eq!(watch.line(28, &[]).trim_end(), "? shortcuts │ : commands");
}

#[test]
fn the_keys_are_those_that_do_something_now() {
    let keys = |watch: &mut Watch| {
        watch.look();
        let line = watch.line(100, &[]);
        line.strip_prefix(NONE).unwrap().trim().to_owned()
    };
    let mut watch = Watch::with_keys();
    assert_eq!(keys(&mut watch), KEYS[0]);
    // What `V` hid comes back with it, also where there is no room for both.
    for size in [(102, 40), (60, 30)] {
        for _ in 0..2 {
            watch.screen(size.0, size.1);
            watch.press(char('V'));
            assert_eq!(keys(&mut watch), KEYS[0], "{size:?}");
        }
    }
    // On the Test tab it does nothing.
    watch.press(KeyCode::Tab);
    assert_eq!(keys(&mut watch), "Tab Switch   D Re-debug   Esc Stop");
    watch.press(KeyCode::Tab);
    assert_eq!(keys(&mut watch), KEYS[0]);
    // After the program there is nothing to hide, and nothing to stop.
    watch.last().complete(EndKind::Finished);
    watch.turn();
    assert_eq!(keys(&mut watch), "Tab Switch   D Re-debug   Esc Close");
    watch.press(KeyCode::Escape);
    assert_eq!(keys(&mut watch), "│ ? shortcuts │ : commands");

    // As on macOS.
    assert_eq!(
        keys(&mut Watch::debugging()),
        "Tab Switch   D Re-debug   Esc Stop"
    );
    // Beside what is debugged, and while it ends, the line is what it always is.
    let mut watch = Watch::with_keys();
    watch.press(char('j'));
    assert_eq!(keys(&mut watch), "│ ? shortcuts │ : commands");
    assert_eq!(keys(&mut Watch::stopping()), "│ ? shortcuts │ : commands");
}

/// The keys give way to every letter of a warning.
#[test]
fn a_warning_is_whole_before_there_are_keys() {
    let mut watch = Watch::with_keys();
    let warning = "Could not watch the Workspace: 監視できません";
    let needed = warning.width() as u16;
    watch.app.workspace_watch_warning = Some(warning.into());
    let sent = [entry(CONTEST, Some("Demo Problem B"), accepted())];
    for width in 0..=200 {
        let (left, keys) = watch.parts(width, &sent);
        let room = usize::from(width.saturating_sub(needed + 3));
        let expected = KEYS.into_iter().find(|keys| keys.width() <= room).unwrap();
        assert_eq!(keys, expected, "{width}");
        if width >= needed {
            assert_eq!(left, warning, "{width}");
        }
    }
}

/// After a submission: `D`, the title, the language, the memory, the time that it took, and when it
/// was. Then the other keys, and the result with its problem at last.
#[test]
fn a_receipt_gives_up_its_title_before_the_keys() {
    let watch = Watch::with_keys();
    let sent = [entry(CONTEST, Some("Demo Problem B"), accepted())];
    const FULL: &str = "12:20:31 │ B - Demo Problem B │ C++ │ AC │ 31 ms │ 33348 KiB";
    for (width, left, keys) in [
        // Dates and official names are for the room that is left.
        (
            200,
            "2026-09-09 12:20:31 +0900 │ B - Demo Problem B │ C++23 (GCC 15.2.0) │ AC │ 31 ms │ 33348 KiB",
            KEYS[0],
        ),
        (111, FULL, KEYS[0]),
        (110, FULL, KEYS[1]),
        (98, FULL, KEYS[1]),
        (
            97,
            "12:20:31 │ B - Demo Problem… │ C++ │ AC │ 31 ms │ 33348 KiB",
            KEYS[1],
        ),
        (
            89,
            "12:20:31 │ B - Demo… │ C++ │ AC │ 31 ms │ 33348 KiB",
            KEYS[1],
        ),
        (
            86,
            "12:20:31 │ B - D… │ C++ │ AC │ 31 ms │ 33348 KiB",
            KEYS[1],
        ),
        (85, "12:20:31 │ B │ C++ │ AC │ 31 ms │ 33348 KiB", KEYS[1]),
        (81, "12:20:31 │ B │ C++ │ AC │ 31 ms │ 33348 KiB", KEYS[1]),
        (80, "12:20:31 │ B │ AC │ 31 ms │ 33348 KiB", KEYS[1]),
        (74, "12:20:31 │ B │ AC │ 31 ms", KEYS[1]),
        (62, "12:20:31 │ B │ AC", KEYS[1]),
        (54, "B │ AC", KEYS[1]),
        (44, "B │ AC", KEYS[1]),
        (43, "12:20:31 │ B │ AC", KEYS[2]),
        (30, "B │ AC", KEYS[2]),
        (29, "12:20:31 │ B │ AC", KEYS[3]),
        (17, "B │ AC", KEYS[3]),
    ] {
        let expected = (left.to_owned(), keys);
        assert_eq!(watch.parts(width, &sent), expected, "{width}");
    }
    // Without the keys it is what it is without debugging.
    for width in 0..=16 {
        let usual = Watch::new().line(width, &sent);
        assert_eq!(watch.line(width, &sent), usual, "{width}");
    }
}

/// The history is that of all contests that were open.
#[test]
fn a_submission_to_another_contest_tells_which_one() {
    let watch = Watch::with_keys();
    for (contest, title, wide, narrow) in [
        (CONTEST, Some("Two"), "B - Two", "B"),
        (OTHER_CONTEST, Some("Two"), "abc399/B - Two", "abc399/B"),
        (CONTEST, None, "B", "B"),
        (OTHER_CONTEST, None, "abc399/B", "abc399/B"),
        (OTHER_CONTEST, Some(""), "abc399/B", "abc399/B"),
    ] {
        let sent = [entry(contest, title, accepted())];
        let (left, keys) = watch.parts(120, &sent);
        assert_eq!(keys, KEYS[0]);
        assert!(left.contains(&format!("│ {wide} │")), "{left}");
        let (left, keys) = watch.parts(38 + narrow.len() as u16 + 5, &sent);
        assert_eq!((left, keys), (format!("{narrow} │ AC"), KEYS[1]));
    }
}

/// In every state, with any title, and at any width: as long as there is a key, the problem and the
/// state of the submission are there, and nothing covers anything else.
#[test]
fn the_keys_never_cost_the_result() {
    let watch = Watch::with_keys();
    let progress = |provisional| SubmissionStatus::JudgingProgress {
        judged: 55,
        total: 72,
        provisional,
    };
    let attempt = |attempt| SubmissionDisplayState {
        current: None,
        attempt: Some(attempt),
    };
    let current = |current| SubmissionDisplayState {
        current: Some(current),
        attempt: None,
    };
    let finished = |verdict| state(SubmissionStatus::Finished(SubmissionResult::new(verdict)));
    for (state, told) in [
        (attempt(TuiSubmissionAttemptState::Submitting), "Submitting"),
        (attempt(TuiSubmissionAttemptState::Unknown), "Unknown"),
        (state(SubmissionStatus::WaitingForJudge), "WJ"),
        (state(SubmissionStatus::WaitingForRejudge), "WR"),
        (state(SubmissionStatus::Judging), "Judging"),
        (state(progress(None)), "55/72"),
        (state(progress(Some(Verdict::RuntimeError))), "55/72 RE"),
        (
            current(TuiSubmissionState::TrackingUnavailable),
            "Untracked",
        ),
        (finished(Verdict::CompilationError), "CE"),
        (accepted(), "AC"),
    ] {
        for title in [
            None,
            Some("Demo Problem B"),
            Some("最短経路の復元と全角の題名"),
            Some(&*"A very long title ".repeat(12)),
        ] {
            for contest in [CONTEST, OTHER_CONTEST] {
                let sent = [entry(contest, title, state)];
                let mut before = KEYS.len();
                for width in 0..=200 {
                    let (left, keys) = watch.parts(width, &sent);
                    let context = format!("{width}: {left} | {keys}");
                    // More room never takes a key away.
                    let shown = KEYS.iter().position(|it| *it == keys).unwrap();
                    assert!(shown <= before, "{context}");
                    before = shown;
                    if keys.is_empty() {
                        continue;
                    }
                    assert!(left.contains(told), "{context}");
                    let problem = if contest == CONTEST { "B" } else { "abc399/B" };
                    let fields: Vec<_> = left.split(" │ ").collect();
                    let is_named = |field: &&str| {
                        *field == problem || field.starts_with(&format!("{problem} - "))
                    };
                    assert!(fields.iter().any(is_named), "{context}");
                }
            }
        }
    }
}
