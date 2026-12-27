use super::*;

const LEFT: PointerButton = PointerButton::Left;
/// Below everything else and beside the samples.
const BOTH: Rect = Rect::new(21, 3, 142, 40);

/// The line, with the mouse and a clock.
struct Hand {
    divider: Divider,
    split: Split,
    now: Instant,
}

impl Hand {
    fn new() -> Self {
        Self {
            divider: Divider::default(),
            split: Split::default(),
            now: Instant::now(),
        }
    }

    fn event(&mut self, kind: PointerKind, at: Option<(u16, u16)>) -> bool {
        let Self {
            divider,
            split,
            now,
        } = self;
        divider.pointer(kind, at, BOTH, split, *now)
    }

    fn down(&mut self, x: u16, y: u16) -> bool {
        self.event(PointerKind::Down(LEFT), Some((x, y)))
    }

    fn drag(&mut self, x: u16, y: u16) -> bool {
        self.event(PointerKind::Drag(LEFT), Some((x, y)))
    }

    fn up(&mut self, x: u16, y: u16) -> bool {
        self.event(PointerKind::Up(LEFT), Some((x, y)))
    }

    /// The column of the line.
    fn x(&self) -> u16 {
        self.split.line(BOTH).x
    }

    fn look(&self) -> Look {
        self.divider.look(self.split.line(BOTH))
    }

    /// Down and up at one place on the line, `after` the last event.
    fn click(&mut self, after: u64) {
        self.now += Duration::from_millis(after);
        let x = self.x();
        assert!(self.down(x, 10));
        assert!(self.up(x, 10));
    }

    /// From the line to `x`.
    fn move_to(&mut self, x: u16) {
        let from = self.x();
        assert!(self.down(from, 10));
        assert!(self.drag(x, 11));
        assert!(self.up(x, 11));
    }
}

const HALF: u16 = BOTH.x + 71;

#[test]
fn both_sides_have_their_least_width_and_a_width_always_gives_the_same_column() {
    // As it was before anybody could move it.
    for width in 80..=300 {
        assert_eq!(Split::default().before(width), width - width / 2);
    }
    for of in 80..=300_u16 {
        for before in (MIN_SIDE..of - MIN_SIDE).step_by(7) {
            let split = Split {
                chosen: Some((before, of)),
            };
            assert_eq!(split.before(of), before);
            let mut last = 0;
            for width in 80..=300 {
                let now = split.before(width);
                assert!(now >= MIN_SIDE && width - 1 - now >= MIN_SIDE);
                assert!(now >= last, "a wider screen takes nothing away");
                last = now;
                let exact = f64::from(before) * f64::from(width) / f64::from(of);
                let (least, most) = (f64::from(MIN_SIDE), f64::from(width - 1 - MIN_SIDE));
                assert!((f64::from(now) - exact.clamp(least, most)).abs() <= 0.5);
            }
        }
    }
    // The widest screen there can be.
    let split = Split {
        chosen: Some((u16::MAX - 31, u16::MAX)),
    };
    assert_eq!(split.before(u16::MAX), u16::MAX - 31);
}

#[test]
fn the_line_is_where_the_mouse_is_until_the_button_is_released() {
    let mut hand = Hand::new();
    assert_eq!(hand.x(), HALF);
    // Only the line itself can be taken.
    for x in [HALF - 1, HALF + 1] {
        assert!(!hand.down(x, 10));
        assert!(!hand.drag(x + 5, 10));
        assert!(!hand.up(x + 5, 10));
        assert_eq!(hand.x(), HALF);
    }
    assert!(!hand.event(PointerKind::Down(PointerButton::Right), Some((HALF, 10))));

    assert!(hand.down(HALF, 10));
    assert!(!hand.divider.is_dragged());
    // Along the line nothing moves.
    assert!(hand.drag(HALF, 20));
    assert!(!hand.divider.is_dragged());
    assert_eq!(hand.split, Split::default());
    // Anywhere on the screen, also above and below, and several columns at once.
    for (x, y) in [(HALF + 1, 20), (HALF + 30, 0), (HALF - 25, 200), (HALF, 5)] {
        assert!(hand.drag(x, y));
        assert!(hand.divider.is_dragged());
        assert_eq!((hand.x(), hand.look()), (x, Look::Held));
    }
    // It stops at the least width of each side, and follows again from there.
    let (first, last) = (BOTH.x + MIN_SIDE, BOTH.right() - 1 - MIN_SIDE);
    for (x, expected) in [
        (0, first),
        (first - 1, first),
        (first, first),
        (first + 1, first + 1),
        (last, last),
        (last + 1, last),
        (u16::MAX, last),
        (HALF + 3, HALF + 3),
    ] {
        hand.drag(x, 10);
        assert_eq!(hand.x(), expected, "{x}");
    }
    // The place of the release counts, also if no move came before it.
    assert!(hand.up(HALF + 9, 10));
    assert_eq!(hand.x(), HALF + 9);
    assert!(!hand.divider.is_dragged());
    assert!(!hand.drag(HALF, 10));
    assert_eq!(hand.x(), HALF + 9);
}

#[test]
fn a_press_ends_also_if_nobody_tells_of_the_release() {
    // The mouse comes back without a button.
    let mut hand = Hand::new();
    hand.down(HALF, 10);
    hand.drag(HALF + 20, 10);
    assert!(!hand.event(PointerKind::Move, Some((HALF - 9, 10))));
    assert_eq!((hand.x(), hand.look()), (HALF + 20, Look::Plain));
    assert!(!hand.drag(HALF - 9, 10));
    assert_eq!(hand.x(), HALF + 20);

    // Another press, on the line and elsewhere.
    let mut hand = Hand::new();
    hand.down(HALF, 10);
    hand.drag(HALF + 20, 10);
    assert!(!hand.down(HALF - 9, 10));
    assert_eq!(hand.look(), Look::Plain);
    assert!(!hand.drag(HALF - 12, 10));
    assert_eq!(hand.x(), HALF + 20);
    hand.down(HALF + 20, 10);
    hand.drag(HALF + 22, 10);
    assert!(hand.down(HALF + 22, 10));
    assert!(!hand.divider.is_dragged(), "it is a new one");
    assert!(hand.up(HALF + 22, 10));

    // A release at a place that nobody knows, and a move there.
    for kind in [PointerKind::Up(LEFT), PointerKind::Move] {
        let mut hand = Hand::new();
        hand.down(HALF, 10);
        hand.drag(HALF + 20, 10);
        hand.event(PointerKind::Drag(LEFT), None);
        assert!(hand.divider.is_dragged());
        hand.event(kind, None);
        assert_eq!((hand.x(), hand.look()), (HALF + 20, Look::Plain));
    }
}

#[test]
fn only_two_clicks_at_one_place_bring_the_middle_back() {
    let moved = || {
        let mut hand = Hand::new();
        hand.move_to(HALF + 20);
        hand
    };
    let x = HALF + 20;
    let mut hand = moved();
    hand.click(100);
    assert_eq!(hand.x(), x, "one click changes nothing");
    // With the second release, not with the press.
    hand.now += Duration::from_millis(200);
    hand.down(x, 11);
    assert_eq!(hand.x(), x);
    hand.up(x, 11);
    assert_eq!(hand.split, Split::default());

    // What is not a double click.
    let is_kept = |context: &str, clicks: fn(&mut Hand)| {
        let mut hand = moved();
        clicks(&mut hand);
        assert_eq!(hand.x(), HALF + 20, "{context}");
    };
    is_kept("too late", |hand| {
        hand.click(0);
        hand.click(501);
    });
    is_kept("short drags that end where they began", |hand| {
        for _ in 0..10 {
            hand.now += Duration::from_millis(30);
            hand.down(HALF + 20, 10);
            hand.drag(HALF + 21, 10);
            hand.up(HALF + 20, 10);
        }
    });
    is_kept("a drag after a click", |hand| {
        hand.click(0);
        hand.down(HALF + 20, 10);
        hand.drag(HALF + 21, 10);
        hand.up(HALF + 20, 10);
    });
    is_kept("a click after a drag", |hand| {
        hand.down(HALF + 20, 10);
        hand.drag(HALF + 21, 10);
        hand.up(HALF + 20, 10);
        hand.click(0);
    });
    is_kept("along the line", |hand| {
        for _ in 0..2 {
            hand.down(HALF + 20, 10);
            hand.up(HALF + 20, 14);
        }
    });
    is_kept("two places on the line", |hand| {
        for y in [10, 14] {
            hand.down(HALF + 20, y);
            hand.up(HALF + 20, y);
        }
    });
    is_kept("a click elsewhere between them", |hand| {
        hand.click(0);
        hand.down(HALF, 10);
        hand.up(HALF, 10);
        hand.click(0);
    });
    is_kept("a release that nobody saw", |hand| {
        hand.click(0);
        hand.down(HALF + 20, 10);
        hand.event(PointerKind::Up(LEFT), None);
    });

    // A third click begins anew, and the next pair counts again.
    let mut hand = moved();
    hand.click(0);
    hand.click(100);
    assert_eq!(hand.x(), HALF);
    hand.click(100);
    hand.down(HALF, 10);
    hand.up(HALF + 5, 10);
    assert_eq!(hand.x(), HALF + 5);
}

/// It is lit while the mouse is on it, but not while the mouse only passes with something else.
#[test]
fn the_line_is_lit_under_the_mouse() {
    let mut hand = Hand::new();
    assert_eq!(hand.look(), Look::Plain);
    for (x, look) in [
        (HALF - 1, Look::Plain),
        (HALF, Look::Hovered),
        (HALF + 1, Look::Plain),
        (HALF, Look::Hovered),
    ] {
        assert!(!hand.event(PointerKind::Move, Some((x, 10))));
        assert_eq!(hand.look(), look, "{x}");
    }
    // Outside of the area.
    hand.event(PointerKind::Move, Some((HALF, BOTH.bottom())));
    assert_eq!(hand.look(), Look::Plain);

    hand.event(PointerKind::Move, Some((HALF, 10)));
    hand.down(HALF, 10);
    assert_eq!(hand.look(), Look::Held);
    hand.up(HALF, 10);
    assert_eq!(hand.look(), Look::Hovered);
    // At the end of what it can do, the mouse leaves it.
    hand.down(HALF, 10);
    hand.drag(0, 10);
    assert_eq!(hand.look(), Look::Held);
    hand.up(0, 10);
    assert_eq!(hand.look(), Look::Plain);

    // The scrollbar beside it is held.
    let x = hand.x();
    hand.event(PointerKind::Move, Some((x, 10)));
    assert!(!hand.down(x - 1, 10));
    for at in [x, x + 1, x] {
        assert!(!hand.drag(at, 10));
        assert_eq!(hand.look(), Look::Plain);
    }
    assert!(!hand.up(x, 10));
    assert_eq!(hand.look(), Look::Hovered);
}
