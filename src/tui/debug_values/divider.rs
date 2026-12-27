//! The line between the details and the variables: where the user put it, and what the mouse does
//! with it.
//!
//! Nothing here knows the screen. Terminals do not always tell that a button was released, for
//! example outside of their window. So a press is also over once the mouse moves without a button,
//! or once another button is pressed.

use std::time::{Duration, Instant};

use ratatui::layout::Rect;

use crate::tui::terminal::{PointerButton, PointerKind};

/// Neither side gets fewer columns than this.
pub(super) const MIN_SIDE: u16 = 30;

/// Two clicks count as one double click if the second one ends this soon after the first.
const DOUBLE_CLICK: Duration = Duration::from_millis(500);

/// How the width is divided: so many columns for the details, of so many for both and the line.
/// Another width keeps the ratio, and the same width always gives the same column.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(super) struct Split {
    /// `None` until the user moves the line: half for each.
    chosen: Option<(u16, u16)>,
}

impl Split {
    /// The columns of the details, of `width` for both and the line. That has to be enough for two
    /// sides.
    pub(super) fn before(self, width: u16) -> u16 {
        let before = match self.chosen {
            None => width - width / 2,
            Some((before, of)) => {
                let [before, of, width] = [before, of, width].map(u32::from);
                ((before * width + of / 2) / of) as u16
            }
        };
        before.clamp(MIN_SIDE, width - 1 - MIN_SIDE)
    }

    /// The line itself, between the two parts of `both`.
    pub(super) fn line(self, both: Rect) -> Rect {
        Rect {
            x: both.x + self.before(both.width),
            width: 1,
            ..both
        }
    }
}

/// How the line stands out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Look {
    Plain,
    /// The mouse is on it.
    Hovered,
    /// The user holds it, wherever the mouse is.
    Held,
}

/// The left button went down on the line, and it is still down as far as anybody knows.
#[derive(Debug, Clone, Copy)]
struct Press {
    at: (u16, u16),
    /// The mouse has left the column. The line is where it is from then on.
    is_drag: bool,
    /// The mouse has stayed where it was.
    is_click: bool,
}

#[derive(Debug, Default)]
pub(super) struct Divider {
    /// Where the mouse was seen last without a button that is pressed somewhere else.
    pointer: Option<(u16, u16)>,
    press: Option<Press>,
    /// The last click on the line, if nothing else was clicked since then.
    click: Option<(Instant, (u16, u16))>,
}

impl Divider {
    pub(super) fn is_dragged(&self) -> bool {
        self.press.is_some_and(|press| press.is_drag)
    }

    pub(super) fn look(&self, line: Rect) -> Look {
        if self.press.is_some() {
            Look::Held
        } else if self.pointer.is_some_and(|at| line.contains(at.into())) {
            Look::Hovered
        } else {
            Look::Plain
        }
    }

    /// The mouse did something at the cell `at`, or at a place that nobody knows. `both` is what the
    /// line divides, as `split` tells. Returns whether that was for the line and for nothing else.
    pub(super) fn pointer(
        &mut self,
        kind: PointerKind,
        at: Option<(u16, u16)>,
        both: Rect,
        split: &mut Split,
        now: Instant,
    ) -> bool {
        let is_held = self.press.is_some();
        match kind {
            PointerKind::Down(button) => {
                self.press = None;
                self.pointer = at;
                let line = split.line(both);
                match at.filter(|at| line.contains((*at).into())) {
                    Some(at) if button == PointerButton::Left => {
                        self.press = Some(Press {
                            at,
                            is_drag: false,
                            is_click: true,
                        });
                        true
                    }
                    _ => {
                        self.click = None;
                        false
                    }
                }
            }
            PointerKind::Drag(PointerButton::Left) if is_held => {
                self.follow(at, both, split);
                true
            }
            PointerKind::Up(_) if is_held => {
                self.follow(at, both, split);
                self.end_press(split, now);
                true
            }
            PointerKind::Move => {
                self.press = None;
                self.pointer = at;
                false
            }
            PointerKind::Up(_) => {
                self.pointer = at;
                false
            }
            // Something else is dragged across the line.
            PointerKind::Drag(_) => {
                self.pointer = None;
                is_held
            }
            _ => false,
        }
    }

    fn follow(&mut self, at: Option<(u16, u16)>, both: Rect, split: &mut Split) {
        self.pointer = at;
        let Some(press) = &mut self.press else {
            return;
        };
        press.is_click &= at.is_some_and(|at| is_near(at, press.at));
        let Some((column, _)) = at else {
            return;
        };
        press.is_drag |= column != press.at.0;
        if press.is_drag {
            let before = column.saturating_sub(both.x);
            let before = before.clamp(MIN_SIDE, both.width - 1 - MIN_SIDE);
            split.chosen = Some((before, both.width));
        }
    }

    fn end_press(&mut self, split: &mut Split, now: Instant) {
        let last = self.click.take();
        let Some(press) = self.press.take().filter(|press| press.is_click) else {
            return;
        };
        let is_second = last.is_some_and(|(then, at)| {
            now.saturating_duration_since(then) <= DOUBLE_CLICK && is_near(at, press.at)
        });
        if is_second {
            *split = Split::default();
        } else {
            self.click = Some((now, press.at));
        }
    }
}

/// The same place for a hand that is not quite still. The line is one column wide.
fn is_near(at: (u16, u16), other: (u16, u16)) -> bool {
    at.0 == other.0 && at.1.abs_diff(other.1) <= 1
}

#[cfg(test)]
#[path = "divider_tests.rs"]
mod tests;
