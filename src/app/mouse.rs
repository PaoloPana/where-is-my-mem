//! Mouse helpers shared by the tabs.
//!
//! The renderer records where it drew each clickable element; events are
//! then matched against those areas, which describe what is on screen.

use std::time::{Duration, Instant};

use ratatui::layout::{Position, Rect};

/// Entries the wheel moves the selection by per notch.
pub const WHEEL_STEP: usize = 3;

/// Longest pause between the two clicks of a double click.
const DOUBLE_CLICK: Duration = Duration::from_millis(400);

/// Recognises a second click on the same target shortly after the first.
pub struct ClickTracker<T> {
    last: Option<(Instant, T)>,
}

impl<T> Default for ClickTracker<T> {
    fn default() -> Self {
        ClickTracker { last: None }
    }
}

impl<T: PartialEq> ClickTracker<T> {
    /// Records a click on `target`; true if it completes a double click.
    pub fn click(&mut self, target: T) -> bool {
        self.click_at(target, Instant::now())
    }

    fn click_at(&mut self, target: T, now: Instant) -> bool {
        let double = matches!(
            &self.last,
            Some((at, last)) if *last == target && now.duration_since(*at) <= DOUBLE_CLICK
        );
        // A third click starts over rather than counting as another double.
        self.last = if double { None } else { Some((now, target)) };
        double
    }
}

/// Index of the entry drawn at `pos` in a list whose rows fill `rows`,
/// starting with entry `offset`, out of `len` entries.
pub fn row_at(rows: Rect, offset: usize, len: usize, pos: Position) -> Option<usize> {
    if !rows.contains(pos) {
        return None;
    }
    let index = offset + usize::from(pos.y - rows.y);
    (index < len).then_some(index)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn double_clicks_need_same_target_and_short_pause() {
        let start = Instant::now();
        let mut clicks = ClickTracker::default();
        assert!(!clicks.click_at(1, start));
        assert!(clicks.click_at(1, start + Duration::from_millis(200)));
        // The pair is consumed: the next click is a new single click.
        assert!(!clicks.click_at(1, start + Duration::from_millis(300)));

        assert!(
            !clicks.click_at(2, start + Duration::from_millis(350)),
            "other target"
        );
        assert!(
            !clicks.click_at(2, start + Duration::from_millis(1000)),
            "too slow"
        );
        assert!(clicks.click_at(2, start + Duration::from_millis(1100)));
    }

    #[test]
    fn rows_under_the_pointer() {
        let rows = Rect::new(10, 5, 30, 4);
        assert_eq!(row_at(rows, 0, 100, Position::new(10, 5)), Some(0));
        assert_eq!(row_at(rows, 20, 100, Position::new(39, 8)), Some(23));
        assert_eq!(
            row_at(rows, 0, 2, Position::new(12, 7)),
            None,
            "past the end"
        );
        assert_eq!(
            row_at(rows, 0, 100, Position::new(9, 5)),
            None,
            "left of the list"
        );
        assert_eq!(
            row_at(rows, 0, 100, Position::new(12, 9)),
            None,
            "below the list"
        );
    }
}
