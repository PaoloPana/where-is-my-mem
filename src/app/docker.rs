//! The Docker tab: images, containers, volumes and build cache, each listed
//! by size, loaded in the background; images can be removed after
//! confirmation.

use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread;
use std::time::Instant;

use ratatui::crossterm::event::{KeyCode, KeyEvent, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::{Position, Rect};

use super::Status;
use super::list::ListCursor;
use crate::docker::{self, CacheRecord, Container, Image, Snapshot, Volume};

/// The lists of the Docker tab.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum DockerView {
    #[default]
    Images,
    Containers,
    Volumes,
    BuildCache,
}

impl DockerView {
    pub const ALL: [DockerView; 4] = [
        DockerView::Images,
        DockerView::Containers,
        DockerView::Volumes,
        DockerView::BuildCache,
    ];

    pub fn label(self) -> &'static str {
        match self {
            DockerView::Images => "Images",
            DockerView::Containers => "Containers",
            DockerView::Volumes => "Volumes",
            DockerView::BuildCache => "Build cache",
        }
    }

    fn index(self) -> usize {
        Self::ALL.iter().position(|&v| v == self).unwrap_or(0)
    }

    fn shifted(self, by: isize) -> Self {
        let len = Self::ALL.len() as isize;
        Self::ALL[(self.index() as isize + by).rem_euclid(len) as usize]
    }
}

#[derive(Default)]
pub struct DockerTab {
    pub view: DockerView,
    /// Last successful read, kept on screen while refreshing.
    pub snapshot: Option<Snapshot>,
    /// Why the last read failed, if it did.
    pub error: Option<String>,
    pub loading: Option<LoadJob>,
    pub images: ListCursor,
    pub containers: ListCursor,
    pub volumes: ListCursor,
    pub build_cache: ListCursor,
    /// Where each view's name was last drawn; kept up to date by the renderer.
    pub view_hitboxes: Vec<(Rect, DockerView)>,
    /// Dialog shown on top of the tab; it receives all keys while open.
    pub overlay: Option<DockerOverlay>,
    /// Outcome of the last action, shown in the footer until the next key.
    pub status: Option<Status>,
    /// A refresh was asked for while another was running: the running one
    /// may predate a change, so read again once it is done.
    reload_queued: bool,
}

/// `docker` commands running on a background thread: with many objects,
/// large volumes or a remote daemon, they can take a while.
pub struct LoadJob {
    pub started: Instant,
    rx: Receiver<Result<Snapshot, String>>,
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

impl DockerTab {
    /// Called when the tab is shown: loads everything the first time.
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
                // Keep the same entries selected across refreshes.
                let selected: Vec<_> = DockerView::ALL
                    .iter()
                    .map(|&view| self.key_at(view, self.cursor(view).selected))
                    .collect();
                self.snapshot = Some(snapshot);
                self.error = None;
                for (view, key) in DockerView::ALL.into_iter().zip(selected) {
                    let index = key
                        .and_then(|key| self.position_of(view, &key))
                        .unwrap_or(0);
                    self.cursor_mut(view).selected = index;
                }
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

    pub fn containers(&self) -> &[Container] {
        self.snapshot.as_ref().map_or(&[], |s| &s.containers)
    }

    pub fn volumes(&self) -> &[Volume] {
        self.snapshot.as_ref().map_or(&[], |s| &s.volumes)
    }

    pub fn build_cache(&self) -> &[CacheRecord] {
        self.snapshot.as_ref().map_or(&[], |s| &s.build_cache)
    }

    pub fn selected_image(&self) -> Option<&Image> {
        self.images().get(self.images.selected)
    }

    pub fn cursor(&self, view: DockerView) -> &ListCursor {
        match view {
            DockerView::Images => &self.images,
            DockerView::Containers => &self.containers,
            DockerView::Volumes => &self.volumes,
            DockerView::BuildCache => &self.build_cache,
        }
    }

    pub fn cursor_mut(&mut self, view: DockerView) -> &mut ListCursor {
        match view {
            DockerView::Images => &mut self.images,
            DockerView::Containers => &mut self.containers,
            DockerView::Volumes => &mut self.volumes,
            DockerView::BuildCache => &mut self.build_cache,
        }
    }

    /// Number of entries in `view`.
    pub fn len(&self, view: DockerView) -> usize {
        match view {
            DockerView::Images => self.images().len(),
            DockerView::Containers => self.containers().len(),
            DockerView::Volumes => self.volumes().len(),
            DockerView::BuildCache => self.build_cache().len(),
        }
    }

    /// What identifies entry `index` of `view` across refreshes.
    fn key_at(&self, view: DockerView, index: usize) -> Option<String> {
        match view {
            DockerView::Images => self.images().get(index).map(|i| i.id.clone()),
            DockerView::Containers => self.containers().get(index).map(|c| c.id.clone()),
            DockerView::Volumes => self.volumes().get(index).map(|v| v.name.clone()),
            DockerView::BuildCache => self.build_cache().get(index).map(|r| r.id.clone()),
        }
    }

    fn position_of(&self, view: DockerView, key: &str) -> Option<usize> {
        match view {
            DockerView::Images => self.images().iter().position(|i| i.id == key),
            DockerView::Containers => self.containers().iter().position(|c| c.id == key),
            DockerView::Volumes => self.volumes().iter().position(|v| v.name == key),
            DockerView::BuildCache => self.build_cache().iter().position(|r| r.id == key),
        }
    }

    pub(super) fn handle_key(&mut self, key: KeyEvent) {
        self.status = None;
        let (view, len) = (self.view, self.len(self.view));
        if self.cursor_mut(view).handle_key(key.code, len) {
            return;
        }
        match key.code {
            KeyCode::Right | KeyCode::Char('l') => self.view = self.view.shifted(1),
            KeyCode::Left | KeyCode::Char('h') => self.view = self.view.shifted(-1),
            KeyCode::Char('r') => self.refresh(),
            KeyCode::Char('d') | KeyCode::Delete if view == DockerView::Images => {
                self.ask_remove();
            }
            _ => {}
        }
    }

    /// A click on a view's name shows it; otherwise the wheel scrolls and a
    /// click selects in the current list.
    pub(super) fn handle_mouse(&mut self, mouse: MouseEvent) {
        if mouse.kind == MouseEventKind::Down(MouseButton::Left) {
            let pos = Position::new(mouse.column, mouse.row);
            if let Some(&(_, view)) = self
                .view_hitboxes
                .iter()
                .find(|(area, _)| area.contains(pos))
            {
                self.view = view;
                return;
            }
        }
        let (view, len) = (self.view, self.len(self.view));
        self.cursor_mut(view).handle_mouse(mouse, len);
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
                let len = self.images().len();
                self.images.select(self.images.selected, len);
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
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn views_cycle_both_ways() {
        assert_eq!(DockerView::Images.shifted(1), DockerView::Containers);
        assert_eq!(DockerView::BuildCache.shifted(1), DockerView::Images);
        assert_eq!(DockerView::Images.shifted(-1), DockerView::BuildCache);
        assert_eq!(DockerView::Volumes.shifted(-1), DockerView::Containers);
    }

    #[test]
    fn selection_follows_entries_across_refreshes() {
        let volume = |name: &str| Volume {
            name: name.into(),
            ..Volume::default()
        };
        let mut tab = DockerTab {
            snapshot: Some(Snapshot {
                volumes: vec![volume("a"), volume("b"), volume("c")],
                ..Snapshot::default()
            }),
            ..DockerTab::default()
        };
        tab.volumes.selected = 1;
        let key = tab.key_at(DockerView::Volumes, 1);
        assert_eq!(key.as_deref(), Some("b"));

        // "b" moved to the top after the refresh.
        tab.snapshot.as_mut().unwrap().volumes = vec![volume("b"), volume("c")];
        assert_eq!(tab.position_of(DockerView::Volumes, "b"), Some(0));
        assert_eq!(tab.position_of(DockerView::Volumes, "a"), None);
        assert_eq!(tab.len(DockerView::Volumes), 2);
    }
}
