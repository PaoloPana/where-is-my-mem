//! Selection, marks and scrolling of a list, and where it was last drawn.

use std::collections::HashSet;

use ratatui::crossterm::event::{KeyCode, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::{Position, Rect};

use super::mouse::{WHEEL_STEP, row_at};

#[derive(Debug, Default)]
pub struct ListCursor {
    /// Index of the selected entry.
    pub selected: usize,
    /// First visible row; kept up to date by the renderer.
    pub offset: usize,
    /// Number of visible rows, as of the last render.
    pub height: usize,
    /// Where the rows were last drawn, for the mouse.
    pub rows: Rect,
    /// Keys of the marked entries: what identifies an entry across
    /// refreshes, not its position.
    pub marked: HashSet<String>,
}

impl ListCursor {
    /// Selects entry `index` of a list of `len`, or the closest one.
    pub fn select(&mut self, index: usize, len: usize) {
        self.selected = index.min(len.saturating_sub(1));
    }

    /// Moves the selection for the navigation keys; false for any other key.
    pub fn handle_key(&mut self, code: KeyCode, len: usize) -> bool {
        let page = self.height.max(1);
        let target = match code {
            KeyCode::Up | KeyCode::Char('k') => self.selected.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => self.selected.saturating_add(1),
            KeyCode::PageUp => self.selected.saturating_sub(page),
            KeyCode::PageDown => self.selected.saturating_add(page),
            KeyCode::Home | KeyCode::Char('g') => 0,
            KeyCode::End | KeyCode::Char('G') => usize::MAX,
            _ => return false,
        };
        self.select(target, len);
        true
    }

    /// Marks the entry with key `key`, or unmarks it.
    pub fn toggle_mark(&mut self, key: String) {
        if !self.marked.remove(&key) {
            self.marked.insert(key);
        }
    }

    /// The wheel scrolls and a click selects, over the rows only. Returns
    /// the index of the entry clicked, if any.
    pub fn handle_mouse(&mut self, mouse: MouseEvent, len: usize) -> Option<usize> {
        let pos = Position::new(mouse.column, mouse.row);
        if !self.rows.contains(pos) {
            return None;
        }
        match mouse.kind {
            MouseEventKind::ScrollDown => {
                self.select(self.selected.saturating_add(WHEEL_STEP), len)
            }
            MouseEventKind::ScrollUp => self.select(self.selected.saturating_sub(WHEEL_STEP), len),
            MouseEventKind::Down(MouseButton::Left) => {
                let index = row_at(self.rows, self.offset, len, pos)?;
                self.selected = index;
                return Some(index);
            }
            _ => {}
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::crossterm::event::KeyModifiers;

    fn mouse(kind: MouseEventKind, column: u16, row: u16) -> MouseEvent {
        MouseEvent {
            kind,
            column,
            row,
            modifiers: KeyModifiers::NONE,
        }
    }

    #[test]
    fn keys_move_within_bounds() {
        let mut cursor = ListCursor {
            height: 10,
            ..ListCursor::default()
        };
        assert!(cursor.handle_key(KeyCode::Down, 5));
        assert_eq!(cursor.selected, 1);
        assert!(cursor.handle_key(KeyCode::PageDown, 5));
        assert_eq!(cursor.selected, 4);
        assert!(cursor.handle_key(KeyCode::Home, 5));
        assert_eq!(cursor.selected, 0);
        assert!(cursor.handle_key(KeyCode::Up, 5));
        assert_eq!(cursor.selected, 0);
        assert!(!cursor.handle_key(KeyCode::Char('r'), 5));
        assert!(cursor.handle_key(KeyCode::End, 0));
        assert_eq!(cursor.selected, 0, "empty list");
    }

    #[test]
    fn marks_toggle_by_key() {
        let mut cursor = ListCursor::default();
        cursor.toggle_mark("a".into());
        cursor.toggle_mark("b".into());
        cursor.toggle_mark("a".into());
        assert_eq!(cursor.marked, HashSet::from(["b".to_owned()]));
    }

    #[test]
    fn mouse_over_the_rows_only() {
        let mut cursor = ListCursor {
            rows: Rect::new(0, 5, 40, 3),
            offset: 10,
            ..ListCursor::default()
        };
        let clicked = cursor.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 3, 6), 20);
        assert_eq!(clicked, Some(11));
        assert_eq!(cursor.selected, 11);
        cursor.handle_mouse(mouse(MouseEventKind::ScrollDown, 3, 6), 20);
        assert_eq!(cursor.selected, 14);
        cursor.handle_mouse(mouse(MouseEventKind::ScrollDown, 3, 1), 20);
        assert_eq!(cursor.selected, 14, "outside the rows");
    }
}
