//! The bulk cleanup of the Docker tab: a dialog to tick what to remove,
//! then a background job that removes it.

use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread;
use std::time::Instant;

use ratatui::crossterm::event::{KeyCode, KeyEvent, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::{Position, Rect};

use super::dialog::{Answer, Question};
use crate::docker::{CleanupOption, CleanupPlan, CleanupReport, Selection, run_cleanup};
use crate::i18n::tr;

/// The options as ticked, with a cursor on one of them. Nothing is ticked
/// at first: what to remove must be chosen.
#[derive(Debug, Default)]
pub struct CleanupDialog {
    pub selection: Selection,
    /// Index of the highlighted option in `CleanupOption::ALL`.
    pub cursor: usize,
    /// Why running did nothing, shown in the dialog until the next key.
    pub notice: Option<&'static str>,
    /// The Remove and Cancel buttons; Remove has the focus at first.
    pub question: Question,
    /// Where each option's row was last drawn; kept up to date by the renderer.
    pub option_rows: Vec<(Rect, usize)>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum DialogOutcome {
    Stay,
    Cancel,
    Run,
}

impl CleanupDialog {
    /// `↑` `↓` move between the options, space or a digit ticks; Enter
    /// presses the focused button (Remove at first), `←` `→` or Tab move
    /// that focus, `y` runs and Esc, `n` or `q` cancel. Other keys do
    /// nothing.
    pub fn handle_key(&mut self, key: KeyEvent) -> DialogOutcome {
        self.notice = None;
        let last = CleanupOption::ALL.len() - 1;
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => self.cursor = self.cursor.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => self.cursor = (self.cursor + 1).min(last),
            KeyCode::Char(' ') => self.toggle(self.cursor),
            KeyCode::Char(digit @ '1'..='9') => {
                let index = digit as usize - '1' as usize;
                if index <= last {
                    self.cursor = index;
                    self.toggle(index);
                }
            }
            _ => return Self::outcome(self.question.handle_key(key)),
        }
        DialogOutcome::Stay
    }

    /// A click on an option ticks it; a click on a button presses it.
    pub fn handle_mouse(&mut self, mouse: MouseEvent) -> DialogOutcome {
        if mouse.kind != MouseEventKind::Down(MouseButton::Left) {
            return DialogOutcome::Stay;
        }
        let pos = Position::new(mouse.column, mouse.row);
        if let Some(&(_, index)) = self.option_rows.iter().find(|(area, _)| area.contains(pos)) {
            self.notice = None;
            self.cursor = index;
            self.toggle(index);
            return DialogOutcome::Stay;
        }
        Self::outcome(self.question.handle_mouse(mouse))
    }

    fn outcome(answer: Option<Answer>) -> DialogOutcome {
        match answer {
            Some(Answer::Confirm) => DialogOutcome::Run,
            Some(Answer::Cancel) => DialogOutcome::Cancel,
            None => DialogOutcome::Stay,
        }
    }

    fn toggle(&mut self, index: usize) {
        self.selection = self.selection.toggled(CleanupOption::ALL[index]);
    }
}

/// A cleanup, or the removal of marked entries, running on a background
/// thread.
pub struct CleanupJob {
    /// The dialog's title while it runs.
    pub title: &'static str,
    /// What it is doing, e.g. "Cleaning up", for the progress line.
    pub action: &'static str,
    pub started: Instant,
    /// Entries to remove.
    pub total: usize,
    done: Arc<AtomicUsize>,
    rx: Receiver<CleanupReport>,
}

impl CleanupJob {
    pub fn start(plan: CleanupPlan, title: &'static str, action: &'static str) -> io::Result<Self> {
        let (tx, rx) = mpsc::channel();
        let done = Arc::new(AtomicUsize::new(0));
        let total = plan.len();
        let counter = Arc::clone(&done);
        thread::Builder::new()
            .name("docker-cleanup".into())
            .spawn(move || {
                let _ = tx.send(run_cleanup(&plan, &counter));
            })?;
        Ok(CleanupJob {
            title,
            action,
            started: Instant::now(),
            total,
            done,
            rx,
        })
    }

    /// Entries handled so far, removed or refused.
    pub fn done(&self) -> usize {
        self.done.load(Ordering::Relaxed)
    }

    /// The report once the job is over.
    pub fn try_finish(&self) -> Option<Result<CleanupReport, String>> {
        match self.rx.try_recv() {
            Ok(report) => Some(Ok(report)),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => {
                Some(Err(tr!("the cleanup stopped unexpectedly").into()))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(dialog: &mut CleanupDialog, code: KeyCode) -> DialogOutcome {
        dialog.handle_key(KeyEvent::from(code))
    }

    #[test]
    fn choosing_takes_keys_without_cancelling() {
        let mut dialog = CleanupDialog::default();
        assert_eq!(
            dialog.selection,
            Selection::default(),
            "nothing ticked at first"
        );

        assert_eq!(press(&mut dialog, KeyCode::Char(' ')), DialogOutcome::Stay);
        assert!(dialog.selection.images);
        assert_eq!(press(&mut dialog, KeyCode::Down), DialogOutcome::Stay);
        assert_eq!(press(&mut dialog, KeyCode::Down), DialogOutcome::Stay);
        assert_eq!(press(&mut dialog, KeyCode::Down), DialogOutcome::Stay);
        assert_eq!(dialog.cursor, 2, "stops at the last option");
        assert_eq!(press(&mut dialog, KeyCode::Char('2')), DialogOutcome::Stay);
        assert!(dialog.selection.containers);
        assert_eq!(dialog.cursor, 1, "a digit also moves the cursor");
        assert_eq!(press(&mut dialog, KeyCode::Char('9')), DialogOutcome::Stay);
        assert_eq!(press(&mut dialog, KeyCode::Char('x')), DialogOutcome::Stay);
        assert_eq!(
            dialog.selection,
            Selection {
                images: true,
                containers: true,
                volumes: false
            }
        );
    }

    #[test]
    fn enter_runs_and_only_explicit_keys_cancel() {
        let mut dialog = CleanupDialog {
            notice: Some("old"),
            ..CleanupDialog::default()
        };
        assert_eq!(press(&mut dialog, KeyCode::Enter), DialogOutcome::Run);
        assert_eq!(dialog.notice, None, "a key clears the notice");
        assert_eq!(press(&mut dialog, KeyCode::Char('y')), DialogOutcome::Run);
        for code in [KeyCode::Esc, KeyCode::Char('n'), KeyCode::Char('q')] {
            assert_eq!(press(&mut dialog, code), DialogOutcome::Cancel);
        }
        // With the focus moved to Cancel, Enter cancels.
        assert_eq!(press(&mut dialog, KeyCode::Tab), DialogOutcome::Stay);
        assert_eq!(press(&mut dialog, KeyCode::Enter), DialogOutcome::Cancel);
        assert_eq!(press(&mut dialog, KeyCode::Char('x')), DialogOutcome::Stay);
    }

    #[test]
    fn clicks_tick_options_and_press_buttons() {
        let mut dialog = CleanupDialog {
            option_rows: vec![
                (Rect::new(10, 4, 40, 1), 0),
                (Rect::new(10, 5, 40, 1), 1),
                (Rect::new(10, 6, 40, 1), 2),
            ],
            ..CleanupDialog::default()
        };
        dialog.question.buttons = vec![
            (Rect::new(10, 9, 10, 1), Answer::Confirm),
            (Rect::new(22, 9, 8, 1), Answer::Cancel),
        ];
        let click = |column, row| MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column,
            row,
            modifiers: ratatui::crossterm::event::KeyModifiers::NONE,
        };
        assert_eq!(dialog.handle_mouse(click(15, 6)), DialogOutcome::Stay);
        assert!(dialog.selection.volumes);
        assert_eq!(dialog.cursor, 2);
        assert_eq!(
            dialog.handle_mouse(click(15, 8)),
            DialogOutcome::Stay,
            "between rows"
        );
        assert_eq!(dialog.handle_mouse(click(24, 9)), DialogOutcome::Cancel);
        assert_eq!(dialog.handle_mouse(click(12, 9)), DialogOutcome::Run);
    }
}
