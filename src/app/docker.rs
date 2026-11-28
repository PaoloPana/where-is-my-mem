//! The Docker tab: images listed by size, loaded in the background, and
//! removed after confirmation.

use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread;
use std::time::Instant;

use ratatui::crossterm::event::{KeyCode, KeyEvent, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::{Position, Rect};

use super::Status;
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
    /// Dialog shown on top of the tab; it receives all keys while open.
    pub overlay: Option<DockerOverlay>,
    /// Outcome of the last action, shown in the footer until the next key.
    pub status: Option<Status>,
    /// A refresh was asked for while another was running: the running one
    /// may predate a change, so read again once it is done.
    reload_queued: bool,
}

pub enum DockerOverlay {
    /// Waiting for the user to confirm removing an image (as it was listed).
    ConfirmRemove { image: Image },
    /// The image is being removed on a background thread.
    Removing(RemoveJob),
}

pub struct RemoveJob {
    pub image: Image,
    pub started: Instant,
    rx: Receiver<Result<(), String>>,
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
            self.reload_queued = true;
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

    /// Picks up the results of finished background work, if any.
    pub(super) fn check(&mut self) {
        self.check_removal();
        self.check_load();
    }

    fn check_load(&mut self) {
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
        if std::mem::take(&mut self.reload_queued) {
            self.refresh();
        }
    }

    /// Whether background work is running that the screen should follow.
    pub fn is_busy(&self) -> bool {
        self.loading.is_some() || matches!(self.overlay, Some(DockerOverlay::Removing(_)))
    }

    pub fn images(&self) -> &[Image] {
        self.snapshot.as_ref().map_or(&[], |s| &s.images)
    }

    pub fn selected_image(&self) -> Option<&Image> {
        self.images().get(self.selected)
    }

    pub(super) fn handle_key(&mut self, key: KeyEvent) {
        self.status = None;
        let page = self.list_height.max(1);
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => self.select(self.selected.saturating_sub(1)),
            KeyCode::Down | KeyCode::Char('j') => self.select(self.selected.saturating_add(1)),
            KeyCode::PageUp => self.select(self.selected.saturating_sub(page)),
            KeyCode::PageDown => self.select(self.selected.saturating_add(page)),
            KeyCode::Home | KeyCode::Char('g') => self.select(0),
            KeyCode::End | KeyCode::Char('G') => self.select(usize::MAX),
            KeyCode::Char('r') => self.refresh(),
            KeyCode::Char('d') | KeyCode::Delete => self.ask_remove(),
            _ => {}
        }
    }

    pub(super) fn handle_overlay_key(&mut self, key: KeyEvent) {
        match self.overlay.take() {
            // Only an explicit `y` confirms; any other key cancels.
            Some(DockerOverlay::ConfirmRemove { image }) => {
                if matches!(key.code, KeyCode::Char('y' | 'Y')) {
                    self.start_remove(image);
                }
            }
            // Keys are ignored until the removal is over.
            busy @ Some(DockerOverlay::Removing(_)) => self.overlay = busy,
            None => {}
        }
    }

    /// Asks for confirmation, or explains in the footer why the selected
    /// image cannot be removed.
    fn ask_remove(&mut self) {
        let Some(image) = self.selected_image() else {
            return;
        };
        match image.removal_blocker() {
            Some(reason) => {
                self.status = Some(Status::Error(format!(
                    "Cannot remove {}: {reason}",
                    image.label()
                )));
            }
            None => {
                self.overlay = Some(DockerOverlay::ConfirmRemove {
                    image: image.clone(),
                });
            }
        }
    }

    fn start_remove(&mut self, image: Image) {
        let (tx, rx) = mpsc::channel();
        let id = image.id.clone();
        let spawned = thread::Builder::new()
            .name("docker-rm".into())
            .spawn(move || {
                let _ = tx.send(docker::remove_image(&id));
            });
        match spawned {
            Ok(_) => {
                self.overlay = Some(DockerOverlay::Removing(RemoveJob {
                    image,
                    started: Instant::now(),
                    rx,
                }));
            }
            Err(e) => self.status = Some(Status::Error(format!("Cannot remove the image: {e}"))),
        }
    }

    /// Applies the result of a finished removal, if any.
    fn check_removal(&mut self) {
        let result = match &self.overlay {
            Some(DockerOverlay::Removing(job)) => match job.rx.try_recv() {
                Ok(result) => result,
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => Err("the operation stopped unexpectedly".into()),
            },
            _ => return,
        };
        let Some(DockerOverlay::Removing(job)) = self.overlay.take() else {
            return;
        };
        let label = job.image.label();
        match result {
            Ok(()) => {
                // Drop it at once; the next image slides into the selected row.
                if let Some(snapshot) = &mut self.snapshot {
                    snapshot.images.retain(|image| image.id != job.image.id);
                }
                self.select(self.selected);
                self.status = Some(Status::Info(format!("Removed {label}")));
            }
            Err(e) => {
                let reason = e.lines().next().unwrap_or_default();
                self.status = Some(Status::Error(format!("Could not remove {label}: {reason}")));
            }
        }
        // Docker's totals change, and a failure may have removed some tags.
        self.refresh();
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
