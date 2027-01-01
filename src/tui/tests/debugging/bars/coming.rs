//! What is coming while everything else of the same answer is there: nothing new waits for it, nothing
//! old stays in its place, and nothing around it moves.

use super::*;
use crate::debugger::{Kind, Missing};
use crate::tui::debug_values::program::{coming, keyed, without};

const LOADING: &str = "Loading…";
const LIMIT: &str = "(limit exceeded)";

/// A loop at its turn `n`, which every value tells. `state` says what of the large ones is there. Those
/// that come first are short, and their columns would be narrow without the others.
fn turn(n: u64, state: impl Fn(&str, Whole) -> Whole) -> Program {
    let of =
        move |row: u64, at: u64| (if row < 2 { 100 } else { 100_000 } + row) * 100 + n + at / 9;
    let rows = || {
        (0..8).map(move |row| {
            let length = if row < 2 { 2 } else { 40 };
            (0..length).map(|at| of(row, at)).collect::<Vec<_>>()
        })
    };
    let pair = Whole::One(Kind::Pair, format!("({n}, {{1, 2, 3, 4}})"));
    let large = [
        ("s", row((0..40).map(|at| of(5, at)))),
        ("g", table(rows())),
        ("m", keyed((0..8).map(|key| key * 7).zip(rows()))),
    ];
    let large = large.map(|(name, value)| (name, state(name, value)));
    let small = [
        ("i", number(n)),
        ("p", state("p", pair)),
        ("j", number(n + 50)),
    ];
    let after = [("a", row((0..40).map(|at| of(5, at))))];
    Program::main(small.into_iter().chain(large).chain(after))
}

fn there(_: &str, value: Whole) -> Whole {
    value
}

fn nothing(_: &str, value: Whole) -> Whole {
    coming(value)
}

/// The first rows came.
fn a_part(_: &str, value: Whole) -> Whole {
    match value {
        Whole::One(..) => coming(value),
        Whole::Row(..) => without(Missing::Coming, 0..1, value),
        _ => without(Missing::Coming, 2..8, value),
    }
}

/// The screen on which everything of that turn is there.
fn whole(n: u64) -> Vec<String> {
    Watch::with_variables(&turn(n, there)).variables()
}

/// Every character is at its place among the `whole` lines, or nothing is there. If there is a `reason`,
/// it stands in the place of something that is missing. Returns how many lines lack something.
#[track_caller]
fn gaps(lines: &[String], whole: &[String], reason: &str) -> usize {
    let context = format!("\n{}\n\n{}\n", lines.join("\n"), whole.join("\n"));
    assert_eq!(lines.len(), whole.len(), "{context}");
    let mut count = 0;
    for (line, whole) in lines.iter().zip(whole) {
        if line == whole {
            continue;
        }
        count += 1;
        let blank = " ".repeat(reason.chars().count());
        let left = line.replacen(reason, &blank, 1);
        let mut whole = whole.chars();
        for char in left.chars() {
            let expected = whole.next().unwrap_or(' ');
            assert!(char == ' ' || char == expected, "{line:?}: {context}");
        }
    }
    let has_reason = lines.iter().any(|line| line.contains(reason));
    assert!(count == 0 || has_reason, "{context}");
    count
}

/// The stop that the numbers on the screen tell: `n`, and those with 7 digits. Nothing if there are none.
#[track_caller]
fn stop_of(watch: &mut Watch) -> Option<u64> {
    let lines = watch.variables();
    let text = lines.join("\n");
    let mut numbers = text.split(|it: char| !it.is_ascii_digit());
    let small = lines.iter().filter_map(|line| line.strip_prefix("  n = "));
    let large = numbers.by_ref().filter(|it| it.len() == 7);
    let large = large.map(|it| it[..2].parse::<u64>().unwrap() - 10);
    let mut stops = small.map(|it| it.trim().parse().unwrap()).chain(large);
    let first = stops.next();
    assert!(stops.all(|stop| Some(stop) == first), "{first:?}:\n{text}");
    first
}

impl Watch {
    /// The program stops again 20 ms after it went on, and GDB gives this answer first.
    fn comes_to(&mut self, program: &Program) {
        self.goes_on();
        self.now += ms(10);
        self.stops_without_values();
        self.now += ms(10);
        self.answers(program);
        self.look();
    }

    /// GDB says that it is at work.
    fn works(&self) {
        let session = self.last();
        session.values.borrow_mut().as_mut().unwrap().heard_at = self.now;
    }

    fn asked_for(&self) -> usize {
        self.last().views.borrow().len()
    }
}

/// Nothing of the stop before is left once the first answer to the next one is there, and only the place
/// of what is missing is empty. It says so after 0.2 seconds, without another answer.
#[test]
fn what_is_new_does_not_wait_for_what_is_coming() {
    // With a pair, an array on one line, and 2 tables with 5 rows each on the screen.
    for (state, expected) in [
        (nothing as fn(&str, Whole) -> Whole, 2 + 2 * 5),
        (a_part, 2 + 2 * 3),
    ] {
        let mut watch = Watch::with_variables(&turn(10, there));
        for n in 11..14 {
            watch.comes_to(&turn(n, state));
            let lines = watch.variables();
            let missing = gaps(&lines, &whole(n), "");
            assert_eq!(missing, expected, "{lines:?}");
            assert!(
                lines[1].contains(&format!("i = {n}"))
                    && lines[1].contains(&format!("j = {}", n + 50))
            );
            assert_eq!(lines.last(), whole(n).last(), "a");
            watch.now += ms(199);
            watch.look();
            assert_eq!(watch.variables(), lines);
            watch.now += ms(1);
            assert!(watch.look(), "the loop notices it");
            let lines = watch.variables();
            assert!(gaps(&lines, &whole(n), LOADING) > 0);
            watch.answers(&turn(n, there));
            watch.look();
            assert_eq!(watch.variables(), whole(n));
            watch.now += ms(500);
        }
    }
}

/// Whoever steps quickly sees what never comes in time, and everything else at every stop.
#[test]
fn a_step_does_not_begin_the_time_of_a_place_anew() {
    let without_s = |name: &str, value| if name == "s" { coming(value) } else { value };
    let mut watch = Watch::with_variables(&turn(10, there));
    let start = watch.now + ms(20);
    let reason = |watch: &Watch| {
        if watch.now - start < ms(200) {
            ""
        } else {
            LOADING
        }
    };
    for n in 11..40 {
        watch.comes_to(&turn(n, without_s));
        assert_eq!(gaps(&watch.variables(), &whole(n), reason(&watch)), 1);
        watch.now += ms(13);
        watch.look();
        assert_eq!(gaps(&watch.variables(), &whole(n), reason(&watch)), 1);
    }
    // Once it was there, the next time is a new one.
    watch.comes_to(&turn(40, there));
    assert_eq!(watch.variables(), whole(40));
    watch.comes_to(&turn(41, without_s));
    assert_eq!(gaps(&watch.variables(), &whole(41), ""), 1);
    // Also if nothing at all was there in between.
    watch.now += ms(300);
    watch.look();
    watch.goes_on();
    watch.now += ms(300);
    watch.look();
    assert_eq!(watch.variables(), ["Running..."]);
    watch.comes_to(&turn(42, without_s));
    assert_eq!(gaps(&watch.variables(), &whole(42), ""), 1);
}

/// What says that it is loading says so until it is there, whether an answer was late or has told of it.
#[test]
fn what_is_loading_is_not_empty_again() {
    let mut watch = Watch::with_variables(&turn(10, there));
    watch.undrawn([char('L'); 39]);
    watch.unanswered();
    watch.look();
    watch.now += ms(200);
    watch.look();
    let line = |watch: &mut Watch| watch.variables()[3].clone();
    assert_eq!(line(&mut watch), "  s = Loading…");
    for n in 11..14 {
        watch.comes_to(&turn(n, a_part));
        assert_eq!(line(&mut watch), "  s = Loading…");
    }
    watch.answers(&turn(13, there));
    watch.look();
    assert!(line(&mut watch).starts_with("  s = {…, 1000"));
}

/// What is not on the screen is neither waited for nor told of, until it gets there.
#[test]
fn only_what_is_on_the_screen_is_waited_for() {
    let names = ["b", "c", "d", "e", "f", "g", "h"];
    let program = |last: Whole| {
        let arrays = names.map(|name| (name, cells(20, 40)));
        Program::main(arrays.into_iter().chain([("z", last)]))
    };
    let missing = program(coming(line(40)));
    let mut watch = Watch::with_variables(&missing);
    let first = watch.variables();
    assert!(
        !first.iter().any(|line| line.starts_with("  z")),
        "{first:?}"
    );
    watch.now += ms(20_000);
    assert!(!watch.look());
    assert_eq!(watch.variables(), first);
    // An array moves as soon as it is read.
    watch.undrawn([char('L'); 9]);
    watch.answers(&missing);
    watch.look();
    watch.draw();
    assert!(watch.columns("b").start > 0);

    let area = watch.values_area().unwrap();
    watch.now += GAP;
    for _ in 0..40 {
        watch.wheel(PointerKind::ScrollDown, (area.x, area.y), &missing);
    }
    let last = |watch: &mut Watch| watch.variables().last().unwrap().clone();
    // The page moves as an array does: what was there stays for a moment.
    assert!(last(&mut watch).starts_with("   4 ↓ 1000400"));
    watch.now += ms(199);
    watch.look();
    assert!(last(&mut watch).starts_with("   4 ↓ 1000400"));
    watch.now += ms(1);
    assert!(watch.look());
    assert_eq!(last(&mut watch), "  z  Loading…");
}

/// 10 seconds without anything of GDB, and nobody believes any more that it comes. It is at work as
/// long as it says so, and what comes later is there.
#[test]
fn a_silent_debugger_is_not_waited_for() {
    let mut watch = Watch::with_variables(&turn(10, there));
    watch.comes_to(&turn(11, a_part));
    let missing = |watch: &mut Watch, reason| {
        watch.look();
        gaps(&watch.variables(), &whole(11), reason)
    };
    for _ in 0..60 {
        watch.now += ms(1000);
        watch.works();
        assert_eq!(missing(&mut watch, LOADING), 8);
    }
    watch.now += ms(9999);
    assert_eq!(missing(&mut watch, LOADING), 8);
    watch.now += ms(1);
    assert!(watch.look(), "the loop notices it");
    assert_eq!(missing(&mut watch, LIMIT), 8);
    // It is there again, and what it did was only very long.
    watch.works();
    assert_eq!(missing(&mut watch, LOADING), 8);
    watch.now += ms(10_000);
    assert_eq!(missing(&mut watch, LIMIT), 8);
    watch.answers(&turn(11, there));
    assert_eq!(missing(&mut watch, ""), 0);

    // Whoever asks for something new waits for it.
    watch.comes_to(&turn(12, a_part));
    watch.now += ms(9000);
    watch.look();
    watch.press(char('L'));
    watch.unanswered();
    watch.look();
    let has = |watch: &mut Watch, reason: &str| {
        watch.look();
        watch.variables().iter().any(|line| line.contains(reason))
    };
    watch.now += ms(9999);
    assert!(has(&mut watch, LOADING) && !has(&mut watch, LIMIT));
    watch.now += ms(1);
    assert!(!has(&mut watch, LOADING) && has(&mut watch, LIMIT));

    // A program that runs can do so for any time.
    watch.goes_on();
    watch.now += ms(60_000);
    watch.look();
    assert_eq!(watch.variables(), ["Running..."]);
    watch.comes_to(&turn(13, a_part));
    assert_eq!(gaps(&watch.variables(), &whole(13), "").min(1), 1);
}

/// The user can change a value while the program stands, and call its functions. What was there before is
/// not what is there now.
#[test]
fn a_value_that_was_changed_is_there_at_once() {
    for state in [nothing, a_part] {
        let mut watch = Watch::with_variables(&turn(10, there));
        watch.now += ms(500);
        watch.answers(&turn(11, state));
        watch.look();
        assert!(gaps(&watch.variables(), &whole(11), "") > 0);
    }
}

/// Only who moves something to where nothing was read yet sees the place before for a moment.
#[test]
fn what_the_user_moves_stays_for_a_moment() {
    let mut watch = Watch::with_variables(&turn(10, there));
    let first = watch.columns("s");
    watch.undrawn([char('L'); 39]);
    watch.answers(&turn(10, a_part));
    watch.look();
    watch.draw();
    assert_eq!(watch.columns("s"), first);
    assert!(watch.variables()[3].starts_with("  s = {100"));
    watch.now += ms(199);
    watch.look();
    watch.draw();
    assert_eq!(watch.columns("s"), first);
    watch.now += ms(1);
    assert!(watch.look());
    assert_eq!(watch.variables()[3], "  s = Loading…");
    watch.answers(&turn(10, there));
    watch.look();
    watch.draw();
    assert_eq!(watch.columns("s").end, 40);
}

/// The first rows that come can be shorter than the place to which the user moved the others.
#[test]
fn rows_that_come_first_move_nothing_to_the_side() {
    let rows = |last: u64| (0..20).map(move |row| vec![row; if row < last { 3 } else { 400 }]);
    let program = |state: fn(&str, Whole) -> Whole| {
        Program::main([("g", state("g", table(rows(2)))), ("z", number(1))])
    };
    let whole = program(there);
    let mut watch = Watch::with_variables(&whole);
    watch.pull(Bar::Columns, "g", (25, 0), &whole);
    watch.mouse_leaves();
    watch.now += GAP;
    watch.stops(&whole);
    watch.draw();
    let (place, entry) = (watch.columns("g"), watch.entry("g"));
    assert!(place.start > 100, "{place:?}");
    for state in [a_part, a_part, nothing, a_part, there] {
        watch.comes_to(&program(state));
        watch.draw();
        let now = watch.entry("g");
        assert_eq!(now.lines, entry.lines);
        // Without any row there is nothing that could be moved.
        if now.columns.total > 0 {
            assert_eq!(now.columns, entry.columns);
            assert_eq!((now.bar, now.rail), (entry.bar.clone(), entry.rail.clone()));
        }
    }
    assert_eq!(watch.columns("g"), place);
}

/// GDB goes far into an array for what is on the screen alone. So it has to know when that changes, and
/// only then.
#[test]
fn a_far_place_is_asked_for_only_while_it_is_on_the_screen() {
    let program = |s: Whole| {
        let arrays = ["b", "c", "d", "e", "f", "g", "h"].map(|name| (name, cells(20, 40)));
        Program::main([("s", s)].into_iter().chain(arrays))
    };
    let (all, missing) = (program(line(5000)), program(coming(line(5000))));
    let mut watch = Watch::with_variables(&all);
    let s = variable("main", "s");
    let sees = |watch: &Watch| watch.view().seen.contains_key(&s);
    let area = watch.values_area().unwrap();
    let wheel = |watch: &mut Watch, kind, program: &Program| {
        let before = watch.asked_for();
        for _ in 0..40 {
            watch.wheel(kind, (area.x, area.y), program);
        }
        watch.asked_for() - before
    };
    // What is near is there wherever the page is, so nobody is told where that is.
    let first = wheel(&mut watch, PointerKind::ScrollDown, &all);
    watch.now += GAP;
    let back = wheel(&mut watch, PointerKind::ScrollUp, &all);
    watch.now += GAP;
    watch.pull(Bar::Values, "s", (200, 0), &all);
    watch.mouse_leaves();
    assert!(sees(&watch));
    assert_eq!(watch.columns("s").end, 5000);
    watch.now += GAP;
    assert_eq!(wheel(&mut watch, PointerKind::ScrollDown, &all), first + 1);
    assert!(!sees(&watch));
    // It was not read there. Once is enough, whether it comes or not.
    watch.step(&missing);
    watch.now += GAP;
    assert_eq!(wheel(&mut watch, PointerKind::ScrollUp, &missing), back + 1);
    assert!(sees(&watch));
    let before = watch.asked_for();
    for _ in 0..3 {
        watch.step(&missing);
    }
    assert_eq!(watch.asked_for(), before);
    watch.step(&all);
    assert_eq!(watch.columns("s").end, 5000, "where it was");
}

/// As long as one row is there an array moves as ever. If none is, it comes back from its beginning.
#[test]
fn an_array_without_any_row_comes_back_from_its_beginning() {
    let program = Program::main([
        (
            "b",
            without(Missing::LimitExceeded, 21..300, cells(300, 100)),
        ),
        ("c", cells(100, 100)),
    ]);
    for turns_wheel in [false, true] {
        let mut watch = Watch::with_variables(&program);
        watch.press_at(']', &program);
        let back = |watch: &mut Watch| {
            watch.now += ms(50);
            if turns_wheel {
                let at = watch.thumb(Bar::Rows, "b");
                watch.wheel(PointerKind::ScrollUp, at, &program);
            } else {
                watch.press_at('K', &program);
            }
            watch.draw();
            watch.rows("b")
        };
        while watch.rows("b").end < 23 {
            watch.press_at('J', &program);
        }
        let here = watch.rows("b");
        assert!(here.start < 21, "{here:?}");
        let moved = back(&mut watch).start;
        assert!(
            (here.start - 4..here.start).contains(&moved),
            "{here:?} {moved}"
        );
        while watch.rows("b").start < 21 {
            watch.press_at('J', &program);
        }
        let lines = watch.variables();
        assert!(lines[2].contains(LIMIT), "{lines:?}");
        assert_eq!(back(&mut watch), 0..5);
        assert_eq!(watch.columns("b").start, 0);
        assert!(!watch.variables()[2].contains(LIMIT));
    }
}

/// Everything at once: the user moves and folds things while the program goes from stop to stop and
/// what is large comes in several answers, if at all. **The first answer to what was asked for last
/// brings everything small of its stop, and no screen has anything of two stops.**
#[test]
fn no_stop_waits_for_the_answers_to_another_one() {
    fn stop(n: u64, came: u64) -> Program {
        let of = |place: u64| (n + 10) * 100_000 + place;
        let grid = |columns: u64| {
            table((0..50).map(|row| (0..columns).map(|at| of(row * 100 + at)).collect()))
        };
        // It takes another number of answers for each of them until all of it is there.
        let part = |takes: u64, value: Whole| match came {
            _ if came >= takes => value,
            0 if takes > 3 => coming(value),
            _ if takes == 3 => without(Missing::Coming, 0..50, value),
            _ => without(Missing::Coming, came * 7..50, value),
        };
        let a = row((0..90).map(of));
        Program::main([
            ("n", number(n)),
            ("a", if came < 2 { coming(a) } else { a }),
            ("b", part(0, grid(50))),
            ("c", part(3, grid(60))),
            ("d", part(4, grid(20))),
            ("e", part(9, grid(70))),
        ])
    }
    for seed in 0..12 {
        let mut random = Random(seed);
        let (mut n, mut came) = (1, 0);
        let mut watch = Watch::with_variables(&stop(n, 9));
        for step in 0..60 {
            let context = format!("seed {seed}, step {step}");
            watch.now += ms([0, 1, 5, 30, 90, 200][random.below(6) as usize]);
            let area = watch.values_area().unwrap();
            let x = area.x + random.below(u64::from(area.width)) as u16;
            let y = area.y + random.below(area.height.into()) as u16;
            match random.below(9) {
                0..=2 => {
                    let key = ['H', 'J', 'K', 'L', ']', '['][random.below(6) as usize];
                    watch.undrawn(vec![char(key); 1 + random.below(9) as usize]);
                }
                3 => {
                    let kind = [PointerKind::ScrollDown, PointerKind::ScrollUp];
                    watch.pointer(kind[random.below(2) as usize], x, y);
                }
                4 => {
                    watch.pointer(PointerKind::Down(LEFT), x, y);
                    watch.pointer(PointerKind::Up(LEFT), x, y);
                }
                5 => came += 1,
                _ => {
                    watch.goes_on();
                    watch.now += ms(random.below(30));
                    watch.stops_without_values();
                    watch.look();
                    let moment = stop_of(&mut watch);
                    assert!(moment.is_none_or(|moment| moment <= n), "{context}");
                    (n, came) = (n + 1, random.below(5));
                }
            }
            if random.is_one_of(4) {
                // Nothing of a stop is on the screen before its first answer.
                watch.look();
                let moment = stop_of(&mut watch);
                assert!(moment.is_none_or(|moment| moment <= n), "{context}");
                continue;
            }
            // What this is the first answer to can change what is asked for, once.
            for _ in 0..2 {
                watch.answers(&stop(n, came));
                watch.look();
            }
            assert_eq!(stop_of(&mut watch), Some(n), "{context}");
        }
        watch.mouse_leaves();
        watch.stops(&stop(n, 9));
        watch.now += ms(1000);
        watch.stops(&stop(n, 9));
        // As if it had always been so.
        let lines = watch.variables();
        assert!(
            !lines.iter().any(|line| line.contains(LOADING)),
            "{lines:?}"
        );
        assert_eq!(stop_of(&mut watch), Some(n), "seed {seed}");
    }
}
