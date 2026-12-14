//! The bulk cleanup of the Docker tab: a dialog to tick what to remove,
//! then a background job that removes it.

use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread;
use std::time::Instant;

use ratatui::crossterm::event::{KeyCode, KeyEvent};

use crate::docker::{CleanupOption, CleanupPlan, CleanupReport, Selection, run_cleanup};

/// The options as ticked, with a cursor on one of them. Nothing is ticked
/// at first: what to remove must be chosen.
#[derive(Debug, Default)]
pub struct CleanupDialog {
    pub selection: Selection,
    /// Index of the highlighted option in `CleanupOption::ALL`.
    pub cursor: usize,
    /// Why `y` did nothing, shown in the dialog until the next key.
    pub notice: Option<&'static str>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum DialogOutcome {
    Stay,
    Cancel,
    Run,
}

impl CleanupDialog {
    /// Arrows move, space or a digit ticks, `y` runs; Esc, `n` and `q`
    /// cancel. Other keys do nothing: unlike a yes/no question, choosing
    /// takes several keys, so they cannot all mean "cancel".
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
            KeyCode::Char('y' | 'Y') => return DialogOutcome::Run,
            KeyCode::Esc | KeyCode::Char('n' | 'N' | 'q') => return DialogOutcome::Cancel,
            _ => {}
        }
        DialogOutcome::Stay
    }

    fn toggle(&mut self, index: usize) {
        self.selection = self.selection.toggled(CleanupOption::ALL[index]);
    }
}

/// A cleanup running on a background thread.
pub struct CleanupJob {
    pub started: Instant,
    /// Entries to remove.
    pub total: usize,
    done: Arc<AtomicUsize>,
    rx: Receiver<CleanupReport>,
}

impl CleanupJob {
    pub fn start(plan: CleanupPlan) -> io::Result<Self> {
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
            Err(TryRecvError::Disconnected) => Some(Err("the cleanup stopped unexpectedly".into())),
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
    fn y_runs_and_only_explicit_keys_cancel() {
        let mut dialog = CleanupDialog {
            notice: Some("old"),
            ..CleanupDialog::default()
        };
        assert_eq!(press(&mut dialog, KeyCode::Char('y')), DialogOutcome::Run);
        assert_eq!(dialog.notice, None, "a key clears the notice");
        for code in [KeyCode::Esc, KeyCode::Char('n'), KeyCode::Char('q')] {
            assert_eq!(press(&mut dialog, code), DialogOutcome::Cancel);
        }
        assert_eq!(press(&mut dialog, KeyCode::Enter), DialogOutcome::Stay);
    }
}
