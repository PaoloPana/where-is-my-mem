//! The function keys, with the meanings file managers such as Midnight
//! Commander give them, as shortcuts for the app's own keys.

use crate::i18n::tr_key;
use ratatui::crossterm::event::{KeyCode, KeyEvent};

/// What a function key does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FunctionAction {
    /// Acts as another key of the tabs.
    Same(KeyCode),
    /// Opens the help.
    Help,
    /// Opens the settings dialog.
    Settings,
    /// Quits.
    Quit,
}

/// A function key and what it does, for the key handling and the help.
#[derive(Debug, Clone, Copy)]
pub struct FunctionKey {
    pub number: u8,
    pub action: FunctionAction,
    /// What it does, in a few words, for the help.
    pub label: &'static str,
}

/// The function keys in use; the others do nothing.
pub const FUNCTION_KEYS: [FunctionKey; 6] = [
    FunctionKey {
        number: 1,
        action: FunctionAction::Help,
        label: tr_key!("help"),
    },
    FunctionKey {
        number: 3,
        action: FunctionAction::Same(KeyCode::Enter),
        label: tr_key!("open the selected folder"),
    },
    FunctionKey {
        number: 5,
        action: FunctionAction::Same(KeyCode::Char('r')),
        label: tr_key!("rescan; in Docker, refresh"),
    },
    FunctionKey {
        number: 8,
        action: FunctionAction::Same(KeyCode::Char('d')),
        label: tr_key!("trash or delete; in Docker, remove"),
    },
    FunctionKey {
        number: 9,
        action: FunctionAction::Settings,
        label: tr_key!("settings"),
    },
    FunctionKey {
        number: 10,
        action: FunctionAction::Quit,
        label: tr_key!("quit"),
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
        assert_eq!(action(KeyCode::F(1)), Some(FunctionAction::Help));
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
