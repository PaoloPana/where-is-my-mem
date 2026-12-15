//! The settings dialog: a few options, each with two or more values, and
//! Save and Cancel buttons.

use ratatui::crossterm::event::{KeyCode, KeyEvent, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::{Position, Rect};

use super::dialog::{Answer, Question};
use crate::i18n::{LanguageSetting, tr};
use crate::settings::{DeleteMethod, Settings};
use crate::tree::SizeMode;

/// One row of the dialog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingRow {
    SizeMode,
    Delete,
    Language,
}

impl SettingRow {
    pub const ALL: [SettingRow; 3] = [
        SettingRow::SizeMode,
        SettingRow::Delete,
        SettingRow::Language,
    ];

    pub fn label(self) -> &'static str {
        match self {
            SettingRow::SizeMode => tr!("Size mode"),
            SettingRow::Delete => tr!("Delete with d"),
            SettingRow::Language => tr!("Language"),
        }
    }

    /// The value of this row in `settings`, as shown.
    pub fn value(self, settings: &Settings) -> String {
        match self {
            SettingRow::SizeMode => settings.size_mode.label().to_owned(),
            SettingRow::Delete => match settings.delete {
                DeleteMethod::Trash => tr!("move to the trash").to_owned(),
                DeleteMethod::Permanent => tr!("delete permanently").to_owned(),
            },
            SettingRow::Language => match settings.language {
                LanguageSetting::System => {
                    tr!("system ({})", LanguageSetting::System.resolve().name())
                }
                fixed => fixed.resolve().name().to_owned(),
            },
        }
    }

    /// What the value of this row in `settings` means, shown below the
    /// options while the row is highlighted.
    pub fn help(self, settings: &Settings) -> &'static str {
        match (self, settings) {
            (SettingRow::SizeMode, s) if s.size_mode == SizeMode::Disk => {
                tr!("Space taken on disk, like du. Also toggled with a.")
            }
            (SettingRow::SizeMode, _) => tr!("Length of the files, like du --apparent-size."),
            (SettingRow::Delete, s) if s.delete == DeleteMethod::Trash => {
                tr!("Entries go to the system trash and can be restored.")
            }
            (SettingRow::Delete, _) => {
                tr!("Entries are deleted at once and cannot be restored.")
            }
            (SettingRow::Language, s) if s.language == LanguageSetting::System => {
                tr!("Follows the language of the system; English if it is not translated.")
            }
            (SettingRow::Language, _) => tr!("Shown in this language, whatever the system's."),
        }
    }

    fn cycle(self, settings: &mut Settings) {
        match self {
            SettingRow::SizeMode => settings.size_mode = settings.size_mode.toggled(),
            SettingRow::Delete => settings.delete = settings.delete.toggled(),
            SettingRow::Language => settings.language = settings.language.next(),
        }
    }
}

/// The settings being edited; nothing changes until they are saved.
#[derive(Debug)]
pub struct SettingsDialog {
    pub draft: Settings,
    /// Index of the highlighted row in `SettingRow::ALL`.
    pub cursor: usize,
    /// The Save and Cancel buttons; Save has the focus at first.
    pub question: Question,
    /// Where each row was last drawn; kept up to date by the renderer.
    pub option_rows: Vec<(Rect, usize)>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum SettingsOutcome {
    Stay,
    Cancel,
    Save(Settings),
}

impl SettingsDialog {
    pub fn new(current: Settings) -> Self {
        SettingsDialog {
            draft: current,
            cursor: 0,
            question: Question::default(),
            option_rows: Vec::new(),
        }
    }

    /// `↑` `↓` move between the rows; space, `←` `→` or a digit change a
    /// value; Enter presses the focused button (Save at first), Tab moves
    /// that focus, `y` saves and Esc, `n` or `q` cancel.
    pub fn handle_key(&mut self, key: KeyEvent) -> SettingsOutcome {
        let last = SettingRow::ALL.len() - 1;
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => self.cursor = self.cursor.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => self.cursor = (self.cursor + 1).min(last),
            KeyCode::Char(' ' | 'h' | 'l') | KeyCode::Left | KeyCode::Right => {
                self.cycle(self.cursor);
            }
            KeyCode::Char(digit @ '1'..='9') => {
                let index = digit as usize - '1' as usize;
                if index <= last {
                    self.cursor = index;
                    self.cycle(index);
                }
            }
            _ => {
                let answer = self.question.handle_key(key);
                return self.outcome(answer);
            }
        }
        SettingsOutcome::Stay
    }

    /// A click on a row changes its value; a click on a button presses it.
    pub fn handle_mouse(&mut self, mouse: MouseEvent) -> SettingsOutcome {
        if mouse.kind != MouseEventKind::Down(MouseButton::Left) {
            return SettingsOutcome::Stay;
        }
        let pos = Position::new(mouse.column, mouse.row);
        if let Some(&(_, index)) = self.option_rows.iter().find(|(area, _)| area.contains(pos)) {
            self.cursor = index;
            self.cycle(index);
            return SettingsOutcome::Stay;
        }
        let answer = self.question.handle_mouse(mouse);
        self.outcome(answer)
    }

    fn outcome(&self, answer: Option<Answer>) -> SettingsOutcome {
        match answer {
            Some(Answer::Confirm) => SettingsOutcome::Save(self.draft),
            Some(Answer::Cancel) => SettingsOutcome::Cancel,
            None => SettingsOutcome::Stay,
        }
    }

    fn cycle(&mut self, index: usize) {
        SettingRow::ALL[index].cycle(&mut self.draft);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::crossterm::event::KeyModifiers;

    fn press(dialog: &mut SettingsDialog, code: KeyCode) -> SettingsOutcome {
        dialog.handle_key(KeyEvent::from(code))
    }

    #[test]
    fn keys_change_the_values_and_enter_saves_them() {
        let mut dialog = SettingsDialog::new(Settings::default());
        assert_eq!(press(&mut dialog, KeyCode::Right), SettingsOutcome::Stay);
        assert_eq!(dialog.draft.size_mode, SizeMode::Apparent);
        assert_eq!(press(&mut dialog, KeyCode::Down), SettingsOutcome::Stay);
        assert_eq!(press(&mut dialog, KeyCode::Down), SettingsOutcome::Stay);
        assert_eq!(press(&mut dialog, KeyCode::Down), SettingsOutcome::Stay);
        assert_eq!(dialog.cursor, 2, "stops at the last row");
        assert_eq!(press(&mut dialog, KeyCode::Right), SettingsOutcome::Stay);
        assert_eq!(dialog.draft.language, LanguageSetting::English);
        assert_eq!(press(&mut dialog, KeyCode::Up), SettingsOutcome::Stay);
        assert_eq!(
            press(&mut dialog, KeyCode::Char(' ')),
            SettingsOutcome::Stay
        );
        assert_eq!(dialog.draft.delete, DeleteMethod::Permanent);
        assert_eq!(
            press(&mut dialog, KeyCode::Char('1')),
            SettingsOutcome::Stay
        );
        assert_eq!(dialog.cursor, 0, "a digit also moves the cursor");
        assert_eq!(dialog.draft.size_mode, SizeMode::Disk);
        assert_eq!(
            press(&mut dialog, KeyCode::Char('x')),
            SettingsOutcome::Stay
        );
        assert_eq!(
            press(&mut dialog, KeyCode::Enter),
            SettingsOutcome::Save(Settings {
                size_mode: SizeMode::Disk,
                delete: DeleteMethod::Permanent,
                language: LanguageSetting::English,
            })
        );
    }

    #[test]
    fn cancelling_drops_the_changes() {
        let mut dialog = SettingsDialog::new(Settings::default());
        press(&mut dialog, KeyCode::Char('2'));
        for code in [KeyCode::Esc, KeyCode::Char('n'), KeyCode::Char('q')] {
            assert_eq!(press(&mut dialog, code), SettingsOutcome::Cancel);
        }
        // With the focus moved to Cancel, Enter cancels.
        assert_eq!(press(&mut dialog, KeyCode::Tab), SettingsOutcome::Stay);
        assert_eq!(press(&mut dialog, KeyCode::Enter), SettingsOutcome::Cancel);
    }

    #[test]
    fn clicks_change_rows_and_press_buttons() {
        let mut dialog = SettingsDialog::new(Settings::default());
        dialog.option_rows = vec![(Rect::new(10, 4, 40, 1), 0), (Rect::new(10, 5, 40, 1), 1)];
        dialog.question.buttons = vec![
            (Rect::new(10, 9, 8, 1), Answer::Confirm),
            (Rect::new(20, 9, 10, 1), Answer::Cancel),
        ];
        let click = |column, row| MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column,
            row,
            modifiers: KeyModifiers::NONE,
        };
        assert_eq!(dialog.handle_mouse(click(15, 5)), SettingsOutcome::Stay);
        assert_eq!(dialog.cursor, 1);
        assert_eq!(dialog.draft.delete, DeleteMethod::Permanent);
        assert_eq!(dialog.handle_mouse(click(15, 7)), SettingsOutcome::Stay);
        assert_eq!(dialog.handle_mouse(click(22, 9)), SettingsOutcome::Cancel);
        assert!(matches!(
            dialog.handle_mouse(click(12, 9)),
            SettingsOutcome::Save(_)
        ));
    }
}
