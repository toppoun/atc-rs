use super::super::program::key;
use super::*;

fn widths(of: [usize; 3]) -> Widths {
    Widths {
        columns: (4..).zip(of).collect(),
        indices: vec![of[0]],
    }
}

fn ms(milliseconds: u64) -> Duration {
    Duration::from_millis(milliseconds)
}

/// The columns get wider with what is drawn, and never narrower before the end.
#[test]
fn columns_are_as_wide_as_they_were_while_something_moves() {
    let (a, b) = (key("main", "a"), key("main", "b"));
    let mut steady = Steady::new();
    let now = Instant::now();
    assert!(!steady.drawn(&a, &widths([1, 2, 3])));
    assert_eq!(steady.widths(&a), None);
    steady.array_moves(&a, widths([1, 2, 3]), Mover::Button);
    assert_eq!(steady.widths(&a), Some(&widths([1, 2, 3])));
    assert!(steady.drawn(&a, &widths([3, 1, 1])));
    assert_eq!(steady.widths(&a), Some(&widths([3, 2, 3])));
    // Another drag of it begins with what it has.
    steady.array_moves(&a, widths([1, 1, 1]), Mover::Button);
    assert_eq!(steady.widths(&a), Some(&widths([3, 2, 3])));
    assert!(!steady.drawn(&b, &widths([9, 9, 9])));
    // No time ends what a button moves.
    assert!(!steady.settle(now + ms(100_000)));
    steady.release();
    assert_eq!(steady.widths(&a), None);
}

/// Each array has its own time, and the page has one for all of them.
#[test]
fn every_clock_counts_for_itself() {
    let [a, b, c] = ["a", "b", "c"].map(|name| key("main", name));
    let mut steady = Steady::new();
    let start = Instant::now();
    let is_wide = |steady: &Steady| [&a, &b, &c].map(|key| steady.widths(key).is_some());
    steady.array_moves(&a, widths([1; 3]), Mover::Step(start));
    let at = |time| start + ms(time);
    steady.array_moves(&b, widths([1; 3]), Mover::Step(at(300)));
    assert!(!steady.settle(at(399)));
    assert_eq!(is_wide(&steady), [true, true, false]);
    assert!(steady.settle(at(400)));
    assert_eq!(is_wide(&steady), [false, true, false]);
    // The page moves with what is on it, and with what comes to it.
    steady.page_moves([(a.clone(), widths([2; 3]))], Mover::Step(at(500)));
    assert!(steady.drawn(&c, &widths([2; 3])));
    assert_eq!(is_wide(&steady), [true; 3]);
    assert!(steady.settle(at(700)));
    assert_eq!(is_wide(&steady), [true, false, true]);
    steady.page_moves([], Mover::Step(at(850)));
    assert!(!steady.settle(at(1249)));
    assert!(steady.settle(at(1250)));
    assert_eq!(is_wide(&steady), [false; 3]);
    // A new form is as narrow as it can be at once.
    steady.array_moves(&a, widths([1; 3]), Mover::Button);
    steady.forget(&a);
    assert_eq!(is_wide(&steady), [false; 3]);
    // The end of a drag is not the end of the wheel.
    steady.array_moves(&a, widths([1; 3]), Mover::Step(at(2000)));
    steady.array_moves(&b, widths([1; 3]), Mover::Button);
    steady.release();
    assert_eq!(is_wide(&steady), [true, false, false]);
}
