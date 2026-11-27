//! The Docker tab: images listed by size, loaded in the background.

use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread;
use std::time::Instant;

use ratatui::crossterm::event::{KeyCode, KeyEvent, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::{Position, Rect};

use super::mouse::{WHEEL_STEP, row_at};
use crate::docker::{self, Image, Snapshot};

#[derive(Default)]
pub struct DockerTab {
    /// Last successful read, kept on screen while refreshing.
    pub snapshot: Option<Snapshot>,
    /// Why the last read failed, if it did.
    pub error: Option<String>,
    pub loading: Option<LoadJob>,
    /// Index of the selected image.
    pub selected: usize,
    /// First visible row of the table; kept up to date by the renderer.
    pub list_offset: usize,
    /// Number of visible rows in the table, as of the last render.
    pub list_height: usize,
    /// Where the table rows were last drawn; kept up to date by the renderer.
    pub rows_area: Rect,
}

/// `docker` commands running on a background thread: with many images and
/// containers, or a remote daemon, they can take a while.
pub struct LoadJob {
    pub started: Instant,
    rx: Receiver<Result<Snapshot, String>>,
}

impl DockerTab {
    /// Called when the tab is shown: loads the images the first time.
    pub(super) fn on_enter(&mut self) {
        if self.snapshot.is_none() {
            self.refresh();
        }
    }

    fn refresh(&mut self) {
        if self.loading.is_some() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        let spawned = thread::Builder::new().name("docker".into()).spawn(move || {
            let _ = tx.send(docker::load());
        });
        match spawned {
            Ok(_) => {
                self.loading = Some(LoadJob {
                    started: Instant::now(),
                    rx,
                });
            }
            Err(e) => self.error = Some(format!("cannot start the docker reader: {e}")),
        }
    }

    /// Picks up the result of a finished load, if any.
    pub(super) fn check(&mut self) {
        let Some(job) = &self.loading else {
            return;
        };
        let result = match job.rx.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err("the docker reader stopped unexpectedly".into()),
        };
        self.loading = None;
        match result {
            Ok(snapshot) => {
                // Keep the same image selected across refreshes.
                let selected_id = self.selected_image().map(|image| image.id.clone());
                self.snapshot = Some(snapshot);
                self.error = None;
                self.selected = selected_id
                    .and_then(|id| self.images().iter().position(|image| image.id == id))
                    .unwrap_or(0);
            }
            Err(e) => self.error = Some(e),
        }
    }

    pub fn is_loading(&self) -> bool {
        self.loading.is_some()
    }

    pub fn images(&self) -> &[Image] {
        self.snapshot.as_ref().map_or(&[], |s| &s.images)
    }

    pub fn selected_image(&self) -> Option<&Image> {
        self.images().get(self.selected)
    }

    pub(super) fn handle_key(&mut self, key: KeyEvent) {
        let page = self.list_height.max(1);
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => self.select(self.selected.saturating_sub(1)),
            KeyCode::Down | KeyCode::Char('j') => self.select(self.selected.saturating_add(1)),
            KeyCode::PageUp => self.select(self.selected.saturating_sub(page)),
            KeyCode::PageDown => self.select(self.selected.saturating_add(page)),
            KeyCode::Home | KeyCode::Char('g') => self.select(0),
            KeyCode::End | KeyCode::Char('G') => self.select(usize::MAX),
            KeyCode::Char('r') => self.refresh(),
            _ => {}
        }
    }

    /// Wheel scrolls the table, a click selects an image.
    pub(super) fn handle_mouse(&mut self, mouse: MouseEvent) {
        let pos = Position::new(mouse.column, mouse.row);
        if !self.rows_area.contains(pos) {
            return;
        }
        match mouse.kind {
            MouseEventKind::ScrollDown => self.select(self.selected.saturating_add(WHEEL_STEP)),
            MouseEventKind::ScrollUp => self.select(self.selected.saturating_sub(WHEEL_STEP)),
            MouseEventKind::Down(MouseButton::Left) => {
                let len = self.images().len();
                if let Some(index) = row_at(self.rows_area, self.list_offset, len, pos) {
                    self.selected = index;
                }
            }
            _ => {}
        }
    }

    fn select(&mut self, index: usize) {
        self.selected = index.min(self.images().len().saturating_sub(1));
    }
}
