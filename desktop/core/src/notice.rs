//! Where Freehand's own notice card goes, and when the pointer belongs to it. The card window keeps one size and one
//! place while it shows: a transparent window that is resized or moved can show a stale frame for a while.

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl Rect {
    pub fn contains(&self, x: f64, y: f64) -> bool {
        x >= self.x && x < self.x + self.width && y >= self.y && y < self.y + self.height
    }
}

pub const WIDTH: f64 = 384.0;                           // the card is 344 wide; the rest is room for its shadow
pub const HEIGHT: f64 = 320.0;                          // three cards, with room for their shadow
const GAP: f64 = 6.0;                                   // from the work area's corner

/// The window's place in the top right corner of *area*, the work area of the screen the person is using.
pub fn corner(area: Rect) -> Rect {
    Rect { x: (area.x + area.width - WIDTH - GAP).round(), y: (area.y + GAP).round(), width: WIDTH, height: HEIGHT }
}

/// Whether the pointer at *cursor* is over a card; *cards* are relative to the window at *window*.
pub fn over_card(cards: &[Rect], window: (f64, f64), cursor: (f64, f64)) -> bool {
    cards.iter().any(|card| card.contains(cursor.0 - window.0, cursor.1 - window.1))
}

#[derive(Debug, PartialEq)]
pub enum Step {
    Hide,
    Show,                                               // placed first: on the screen the person is using
    Stay,
}

/// What the window does when its page says whether it has cards.
pub fn on_report(has_cards: bool, visible: bool) -> Step {
    match (has_cards, visible) {
        (false, _) => Step::Hide,
        (true, false) => Step::Show,
        (true, true) => Step::Stay,                     // a window that shows stays where it is
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_card_sits_in_the_corner_of_the_screen_in_use() {
        let laptop = Rect { x: 0.0, y: 25.0, width: 1440.0, height: 875.0 };
        assert_eq!(corner(laptop), Rect { x: 1440.0 - 384.0 - 6.0, y: 31.0, width: 384.0, height: 320.0 });
        let above = Rect { x: 2000.0, y: -400.0, width: 2560.0, height: 1415.0 };
        assert_eq!(corner(above), Rect { x: 2000.0 + 2560.0 - 384.0 - 6.0, y: -394.0, width: 384.0, height: 320.0 });
        let cards = [Rect { x: 20.0, y: 8.0, width: 344.0, height: 70.0 }];
        assert!(over_card(&cards, (1050.0, 31.0), (1100.0, 60.0)));
        assert!(!over_card(&cards, (1050.0, 31.0), (1060.0, 60.0)), "the shadow's margin lets the pointer through");
        assert!(!over_card(&[], (1050.0, 31.0), (1100.0, 60.0)));
        assert_eq!(on_report(true, false), Step::Show);
        assert_eq!(on_report(true, true), Step::Stay);
        assert_eq!(on_report(false, true), Step::Hide);
    }
}
