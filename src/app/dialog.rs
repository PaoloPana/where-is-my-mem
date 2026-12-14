//! The two buttons of a confirmation dialog, one of them focused.

use ratatui::crossterm::event::{KeyCode, KeyEvent, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::{Position, Rect};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    Confirm,
    Cancel,
}

impl Answer {
    fn other(self) -> Self {
        match self {
            Answer::Confirm => Answer::Cancel,
            Answer::Cancel => Answer::Confirm,
        }
    }
}

/// A confirmation's buttons. The action has the focus at first, so the key
/// that asked for it followed by Enter is enough; it takes two deliberate
/// keys either way, as `y` did before.
#[derive(Debug, Clone)]
pub struct Question {
    pub focus: Answer,
    /// Where each button was last drawn; kept up to date by the renderer.
    pub buttons: Vec<(Rect, Answer)>,
}

impl Default for Question {
    fn default() -> Self {
        Question {
            focus: Answer::Confirm,
            buttons: Vec::new(),
        }
    }
}

impl Question {
    /// Enter picks the focused button; arrows and Tab move the focus; `y`
    /// confirms and `n`, `q` or Esc cancel at once. Other keys do nothing.
    pub fn handle_key(&mut self, key: KeyEvent) -> Option<Answer> {
        match key.code {
            KeyCode::Enter => Some(self.focus),
            KeyCode::Char('y' | 'Y') => Some(Answer::Confirm),
            KeyCode::Char('n' | 'N' | 'q') | KeyCode::Esc => Some(Answer::Cancel),
            KeyCode::Left
            | KeyCode::Right
            | KeyCode::Tab
            | KeyCode::BackTab
            | KeyCode::Char('h' | 'l') => {
                self.focus = self.focus.other();
                None
            }
            _ => None,
        }
    }

    /// A click on a button answers; clicks anywhere else are ignored.
    pub fn handle_mouse(&self, mouse: MouseEvent) -> Option<Answer> {
        if mouse.kind != MouseEventKind::Down(MouseButton::Left) {
            return None;
        }
        let pos = Position::new(mouse.column, mouse.row);
        self.buttons
            .iter()
            .find(|(area, _)| area.contains(pos))
            .map(|&(_, answer)| answer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::crossterm::event::KeyModifiers;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::from(code)
    }

    #[test]
    fn enter_answers_with_the_focused_button() {
        let mut question = Question::default();
        assert_eq!(
            question.handle_key(key(KeyCode::Enter)),
            Some(Answer::Confirm)
        );
        assert_eq!(question.handle_key(key(KeyCode::Right)), None);
        assert_eq!(question.focus, Answer::Cancel);
        assert_eq!(
            question.handle_key(key(KeyCode::Enter)),
            Some(Answer::Cancel)
        );
        assert_eq!(question.handle_key(key(KeyCode::Tab)), None);
        assert_eq!(question.focus, Answer::Confirm);
    }

    #[test]
    fn letters_answer_directly_and_others_do_nothing() {
        let mut question = Question {
            focus: Answer::Cancel,
            ..Question::default()
        };
        assert_eq!(
            question.handle_key(key(KeyCode::Char('y'))),
            Some(Answer::Confirm)
        );
        for code in [KeyCode::Char('n'), KeyCode::Char('q'), KeyCode::Esc] {
            assert_eq!(question.handle_key(key(code)), Some(Answer::Cancel));
        }
        for code in [KeyCode::Char('d'), KeyCode::Char(' '), KeyCode::Up] {
            assert_eq!(question.handle_key(key(code)), None);
        }
    }

    #[test]
    fn clicks_on_buttons_only() {
        let question = Question {
            buttons: vec![
                (Rect::new(10, 5, 8, 1), Answer::Confirm),
                (Rect::new(20, 5, 8, 1), Answer::Cancel),
            ],
            ..Question::default()
        };
        let click = |column, row| MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column,
            row,
            modifiers: KeyModifiers::NONE,
        };
        assert_eq!(question.handle_mouse(click(12, 5)), Some(Answer::Confirm));
        assert_eq!(question.handle_mouse(click(27, 5)), Some(Answer::Cancel));
        assert_eq!(
            question.handle_mouse(click(19, 5)),
            None,
            "between the buttons"
        );
        assert_eq!(question.handle_mouse(click(12, 6)), None);
        let mut scroll = click(12, 5);
        scroll.kind = MouseEventKind::ScrollDown;
        assert_eq!(question.handle_mouse(scroll), None);
    }
}
