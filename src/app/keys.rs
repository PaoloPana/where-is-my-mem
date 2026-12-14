//! The function keys, with the meanings file managers such as Midnight
//! Commander give them, as shortcuts for the app's own keys.

use ratatui::crossterm::event::{KeyCode, KeyEvent};

/// What a function key does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FunctionAction {
    /// Acts as another key of the tabs.
    Same(KeyCode),
    /// Opens the settings dialog.
    Settings,
    /// Quits.
    Quit,
}

/// A function key and what it does.
#[derive(Debug, Clone, Copy)]
pub struct FunctionKey {
    pub number: u8,
    pub action: FunctionAction,
}

/// The function keys in use; the others do nothing.
pub const FUNCTION_KEYS: [FunctionKey; 5] = [
    FunctionKey {
        number: 3,
        action: FunctionAction::Same(KeyCode::Enter),
    },
    FunctionKey {
        number: 5,
        action: FunctionAction::Same(KeyCode::Char('r')),
    },
    FunctionKey {
        number: 8,
        action: FunctionAction::Same(KeyCode::Char('d')),
    },
    FunctionKey {
        number: 9,
        action: FunctionAction::Settings,
    },
    FunctionKey {
        number: 10,
        action: FunctionAction::Quit,
    },
];

/// What `key` does if it is a function key in use, or `Insert`, which
/// marks as in file managers.
pub fn function_action(key: KeyEvent) -> Option<FunctionAction> {
    match key.code {
        KeyCode::F(number) => FUNCTION_KEYS
            .iter()
            .find(|f| f.number == number)
            .map(|f| f.action),
        KeyCode::Insert => Some(FunctionAction::Same(KeyCode::Char(' '))),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn function_keys_map_to_actions() {
        let action = |code| function_action(KeyEvent::from(code));
        assert_eq!(
            action(KeyCode::F(5)),
            Some(FunctionAction::Same(KeyCode::Char('r')))
        );
        assert_eq!(
            action(KeyCode::F(8)),
            Some(FunctionAction::Same(KeyCode::Char('d')))
        );
        assert_eq!(action(KeyCode::F(9)), Some(FunctionAction::Settings));
        assert_eq!(action(KeyCode::F(10)), Some(FunctionAction::Quit));
        assert_eq!(
            action(KeyCode::Insert),
            Some(FunctionAction::Same(KeyCode::Char(' ')))
        );
        assert_eq!(action(KeyCode::F(12)), None);
        assert_eq!(action(KeyCode::Char('r')), None);
    }

    #[test]
    fn each_key_is_listed_once() {
        for (i, key) in FUNCTION_KEYS.iter().enumerate() {
            assert!((1..=12).contains(&key.number));
            assert!(
                FUNCTION_KEYS[i + 1..]
                    .iter()
                    .all(|k| k.number != key.number)
            );
        }
    }
}
