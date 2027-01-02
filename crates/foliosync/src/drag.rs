//! Selecting with the mouse.

use crate::synctex::Spot;

/// How far the mouse has to move, in points.
const SHAKE: f32 = 3.;

/// A selection being made with the mouse, within one page. Positions are in points from the top left of the page.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Drag {
    /// The page, from 0.
    pub page: usize,
    /// Where it began.
    pub from: (f32, f32),
    /// Where the mouse is now.
    pub to: (f32, f32),
}

impl Drag {
    /// The mouse was pressed here.
    pub fn new(page: usize, at: (f32, f32)) -> Drag {
        Drag { page, from: at, to: at }
    }

    /// The mouse is now at `at` on `page`. On another page, the selection stops at the edge of its own.
    pub fn move_to(&mut self, page: usize, at: (f32, f32)) {
        self.to = match page.cmp(&self.page) {
            std::cmp::Ordering::Less => (at.0, 0.),
            std::cmp::Ordering::Equal => at,
            std::cmp::Ordering::Greater => (at.0, 1e6),
        };
    }

    /// Whether something is meant to be selected; a slight shake of the hand isn't a selection.
    pub fn selects(&self) -> bool {
        (self.to.0 - self.from.0).abs() + (self.to.1 - self.from.1).abs() >= SHAKE
    }

    /// It didn't move at all.
    pub fn is_click(&self) -> bool {
        self.from == self.to
    }

    /// The box between the two positions, for [`SyncTex::within`](crate::synctex::SyncTex::within).
    pub fn area(&self) -> Spot {
        let ((x1, y1), (x2, y2)) = (self.from, self.to);
        Spot { page: self.page, x: x1.min(x2), y: y1.min(y2), w: (x1 - x2).abs(), h: (y1 - y2).abs() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selects_within_one_page() {
        let mut drag = Drag::new(1, (50., 60.));
        assert!(drag.is_click() && !drag.selects());
        drag.move_to(1, (51., 61.));
        assert!(!drag.is_click() && !drag.selects());
        drag.move_to(1, (20., 90.));
        assert!(drag.selects());
        assert_eq!(drag.area(), Spot { page: 1, x: 20., y: 60., w: 30., h: 30. });
        drag.move_to(0, (70., 500.));
        assert_eq!(drag.area(), Spot { page: 1, x: 50., y: 0., w: 20., h: 60. });
        drag.move_to(2, (70., 5.));
        assert_eq!((drag.area().y, drag.area().h), (60., 1e6 - 60.));
    }
}
