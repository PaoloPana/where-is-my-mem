//! The Docker tab: images, containers, volumes and build cache, each listed
//! by size, loaded in the background; images, stopped containers and unused
//! volumes can be removed, and the build cache pruned, after confirmation;
//! a cleanup dialog removes all of them in bulk.

use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread;
use std::time::Instant;

use std::collections::HashSet;

use ratatui::crossterm::event::{
    KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::layout::{Position, Rect};

use super::Status;
use super::cleanup::{CleanupDialog, CleanupJob, DialogOutcome};
use super::dialog::{Answer, Question};
use super::list::ListCursor;
use crate::docker::{
    self, CacheRecord, CacheStatus, CleanupPlan, Container, Image, Selection, Snapshot, Volume,
};
use crate::i18n::tr;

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
            DockerView::Images => tr!("Images"),
            DockerView::Containers => tr!("Containers"),
            DockerView::Volumes => tr!("Volumes"),
            DockerView::BuildCache => tr!("Build cache"),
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
    /// Waiting for the user to confirm a removal.
    ConfirmRemove {
        target: Removable,
        question: Question,
    },
    /// Waiting for the user to confirm removing the marked entries of a view.
    ConfirmMarked {
        batch: MarkedBatch,
        question: Question,
    },
    /// Removing on a background thread.
    Removing(RemoveJob),
    /// Choosing what the cleanup removes.
    Cleanup(CleanupDialog),
    /// The cleanup is running on a background thread.
    CleaningUp(CleanupJob),
}

/// The marked entries of a view: those that can go, and why the others
/// cannot.
pub struct MarkedBatch {
    pub view: DockerView,
    pub plan: CleanupPlan,
    /// `label: reason` for each marked entry that is left alone.
    pub skipped: Vec<String>,
}

pub struct RemoveJob {
    pub target: Removable,
    pub started: Instant,
    rx: Receiver<Result<Option<String>, String>>,
}

/// Something the user asked to remove, as it was listed.
#[derive(Debug, Clone)]
pub enum Removable {
    Image(Image),
    Container(Container),
    Volume(Volume),
    /// The reclaimable build cache records, as many and as large as listed.
    BuildCache {
        records: usize,
        size: u64,
    },
}

impl Removable {
    /// The selected entry of `view`, if it can be removed from there.
    fn selected_in(tab: &DockerTab, view: DockerView) -> Option<Self> {
        Self::at(tab, view, tab.cursor(view).selected)
    }

    /// Entry `index` of `view`, if entries of `view` can be removed.
    fn at(tab: &DockerTab, view: DockerView, index: usize) -> Option<Self> {
        match view {
            DockerView::Images => tab.images().get(index).cloned().map(Removable::Image),
            DockerView::Containers => tab
                .containers()
                .get(index)
                .cloned()
                .map(Removable::Container),
            DockerView::Volumes => tab.volumes().get(index).cloned().map(Removable::Volume),
            DockerView::BuildCache => None,
        }
    }

    /// The reclaimable part of the build cache, if there is any.
    fn reclaimable_build_cache(tab: &DockerTab) -> Option<Self> {
        let reclaimable: Vec<&CacheRecord> = tab
            .build_cache()
            .iter()
            .filter(|r| r.status() == CacheStatus::Reclaimable)
            .collect();
        (!reclaimable.is_empty()).then(|| Removable::BuildCache {
            records: reclaimable.len(),
            size: reclaimable.iter().filter_map(|r| r.size).sum(),
        })
    }

    /// Short name for messages.
    pub fn label(&self) -> String {
        match self {
            Removable::Image(image) => image.label().to_owned(),
            Removable::Container(container) => container.name.clone(),
            Removable::Volume(volume) => volume.label().to_owned(),
            Removable::BuildCache { .. } => tr!("the build cache").to_owned(),
        }
    }

    /// "Cannot remove {label}: {reason}", with "delete" for volumes, whose
    /// data goes for good, and "prune" for the build cache.
    fn cannot(&self, reason: &dyn std::fmt::Display) -> String {
        let label = self.label();
        match self {
            Removable::Volume(_) => tr!("Cannot delete {}: {}", label, reason),
            Removable::BuildCache { .. } => tr!("Cannot prune {}: {}", label, reason),
            _ => tr!("Cannot remove {}: {}", label, reason),
        }
    }

    /// "Could not remove {label}: {reason}", after a failed attempt.
    fn failed(&self, reason: &str) -> String {
        let label = self.label();
        match self {
            Removable::Volume(_) => tr!("Could not delete {}: {}", label, reason),
            Removable::BuildCache { .. } => tr!("Could not prune {}: {}", label, reason),
            _ => tr!("Could not remove {}: {}", label, reason),
        }
    }

    /// "Removed {label}", after it went.
    fn done(&self) -> String {
        let label = self.label();
        match self {
            Removable::Volume(_) => tr!("Deleted {}", label),
            Removable::BuildCache { .. } => tr!("Pruned {}", label),
            _ => tr!("Removed {}", label),
        }
    }

    fn removal_blocker(&self) -> Option<String> {
        match self {
            Removable::Image(image) => image.removal_blocker(),
            Removable::Container(container) => container.removal_blocker(),
            Removable::Volume(volume) => volume.removal_blocker(),
            Removable::BuildCache { .. } => None,
        }
    }

    /// Blocking: runs on a background thread. May return a detail for the
    /// footer, such as the space a prune reclaimed.
    fn remove(&self) -> Result<Option<String>, String> {
        match self {
            Removable::Image(image) => docker::remove_image(&image.id).map(|()| None),
            Removable::Container(container) => {
                docker::remove_container(&container.id).map(|()| None)
            }
            Removable::Volume(volume) => docker::remove_volume(&volume.name).map(|()| None),
            Removable::BuildCache { .. } => docker::prune_build_cache()
                .map(|total| total.map(|total| tr!("{} reclaimed", total))),
        }
    }

    fn view(&self) -> DockerView {
        match self {
            Removable::Image(_) => DockerView::Images,
            Removable::Container(_) => DockerView::Containers,
            Removable::Volume(_) => DockerView::Volumes,
            Removable::BuildCache { .. } => DockerView::BuildCache,
        }
    }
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
            Err(e) => self.error = Some(tr!("cannot start the docker reader: {}", e)),
        }
    }

    /// Picks up the results of finished background work, if any.
    pub(super) fn check(&mut self) {
        self.check_removal();
        self.check_cleanup();
        self.check_load();
    }

    fn check_load(&mut self) {
        let Some(job) = &self.loading else {
            return;
        };
        let result = match job.rx.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => {
                Err(tr!("the docker reader stopped unexpectedly").into())
            }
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
                    // Marks of entries that are gone go with them.
                    let keys: HashSet<String> = (0..self.len(view))
                        .filter_map(|i| self.key_at(view, i))
                        .collect();
                    self.cursor_mut(view)
                        .marked
                        .retain(|key| keys.contains(key));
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
        self.loading.is_some()
            || matches!(
                self.overlay,
                Some(DockerOverlay::Removing(_) | DockerOverlay::CleaningUp(_))
            )
    }

    /// What a cleanup with `selection` would remove from the last read.
    pub fn cleanup_plan(&self, selection: Selection) -> CleanupPlan {
        self.snapshot
            .as_ref()
            .map(|s| CleanupPlan::new(s, selection))
            .unwrap_or_default()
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
            KeyCode::Char('d') | KeyCode::Delete if view == DockerView::BuildCache => {
                self.status = Some(Status::Error(
                    tr!("Build cache records are not removed one by one: p prunes the reclaimable ones")
                        .into(),
                ));
            }
            KeyCode::Char('d') | KeyCode::Delete => self.ask_remove(),
            KeyCode::Char('p') if view == DockerView::BuildCache => self.ask_prune(),
            KeyCode::Char('c') if self.snapshot.is_some() => {
                self.overlay = Some(DockerOverlay::Cleanup(CleanupDialog::default()));
            }
            KeyCode::Char(' ') if view != DockerView::BuildCache => {
                let selected = self.cursor(view).selected;
                if let Some(key) = self.key_at(view, selected) {
                    let cursor = self.cursor_mut(view);
                    cursor.toggle_mark(key);
                    cursor.select(selected.saturating_add(1), len);
                }
            }
            _ => {}
        }
    }

    /// Unmarks everything in the current view; false if nothing was marked.
    pub(super) fn clear_marks(&mut self) -> bool {
        let cursor = self.cursor_mut(self.view);
        let had_marks = !cursor.marked.is_empty();
        cursor.marked.clear();
        had_marks
    }

    /// Starts the cleanup ticked in `dialog`, or keeps the dialog open
    /// with a notice when it would remove nothing.
    fn start_cleanup(&mut self, mut dialog: CleanupDialog) {
        let plan = self.cleanup_plan(dialog.selection);
        if plan.is_empty() {
            dialog.notice = Some(if dialog.selection == Selection::default() {
                tr!("Tick at least one option first.")
            } else {
                tr!("Nothing to remove with what is ticked.")
            });
            self.overlay = Some(DockerOverlay::Cleanup(dialog));
            return;
        }
        match CleanupJob::start(plan, tr!("Clean up Docker"), tr!("Cleaning up")) {
            Ok(job) => self.overlay = Some(DockerOverlay::CleaningUp(job)),
            Err(e) => self.status = Some(Status::Error(tr!("Cannot start the cleanup: {}", e))),
        }
    }

    /// Applies the result of a finished cleanup, if any.
    fn check_cleanup(&mut self) {
        let Some(DockerOverlay::CleaningUp(job)) = &self.overlay else {
            return;
        };
        let Some(result) = job.try_finish() else {
            return;
        };
        self.overlay = None;
        match result {
            Ok(report) => {
                // Drop what went at once, without waiting for the next read.
                if let Some(snapshot) = &mut self.snapshot {
                    snapshot
                        .containers
                        .retain(|c| !report.containers.contains(&c.id));
                    snapshot.images.retain(|i| !report.images.contains(&i.id));
                    snapshot
                        .volumes
                        .retain(|v| !report.volumes.contains(&v.name));
                }
                self.images.marked.retain(|id| !report.images.contains(id));
                self.containers
                    .marked
                    .retain(|id| !report.containers.contains(id));
                self.volumes
                    .marked
                    .retain(|name| !report.volumes.contains(name));
                for view in [
                    DockerView::Images,
                    DockerView::Containers,
                    DockerView::Volumes,
                ] {
                    let len = self.len(view);
                    let cursor = self.cursor_mut(view);
                    cursor.select(cursor.selected, len);
                }
                let summary = report.summary();
                self.status = Some(if report.failures.is_empty() {
                    Status::Info(summary)
                } else {
                    Status::Error(summary)
                });
            }
            Err(e) => self.status = Some(Status::Error(tr!("Cleanup interrupted: {}", e))),
        }
        self.refresh();
    }

    /// Asks to prune the reclaimable build cache, or says there is none.
    fn ask_prune(&mut self) {
        match Removable::reclaimable_build_cache(self) {
            Some(target) => {
                self.overlay = Some(DockerOverlay::ConfirmRemove {
                    target,
                    question: Question::default(),
                });
            }
            None => {
                self.status = Some(Status::Error(
                    tr!("Nothing to prune: no build cache record is reclaimable").into(),
                ));
            }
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
        let clicked = self.cursor_mut(view).handle_mouse(mouse, len);
        // Ctrl+click marks, where entries can be removed.
        let mark =
            mouse.modifiers.contains(KeyModifiers::CONTROL) && view != DockerView::BuildCache;
        if let (Some(index), true) = (clicked, mark)
            && let Some(key) = self.key_at(view, index)
        {
            self.cursor_mut(view).toggle_mark(key);
        }
    }

    pub(super) fn handle_overlay_key(&mut self, key: KeyEvent) {
        match self.overlay.take() {
            Some(DockerOverlay::ConfirmRemove {
                target,
                mut question,
            }) => match question.handle_key(key) {
                Some(Answer::Confirm) => self.start_remove(target),
                Some(Answer::Cancel) => {}
                None => self.overlay = Some(DockerOverlay::ConfirmRemove { target, question }),
            },
            Some(DockerOverlay::ConfirmMarked {
                batch,
                mut question,
            }) => match question.handle_key(key) {
                Some(Answer::Confirm) => self.start_marked(batch),
                Some(Answer::Cancel) => {}
                None => self.overlay = Some(DockerOverlay::ConfirmMarked { batch, question }),
            },
            Some(DockerOverlay::Cleanup(mut dialog)) => match dialog.handle_key(key) {
                DialogOutcome::Stay => self.overlay = Some(DockerOverlay::Cleanup(dialog)),
                DialogOutcome::Cancel => {}
                DialogOutcome::Run => self.start_cleanup(dialog),
            },
            // Keys are ignored until the work is over.
            busy @ Some(DockerOverlay::Removing(_) | DockerOverlay::CleaningUp(_)) => {
                self.overlay = busy;
            }
            None => {}
        }
    }

    /// Dialogs only answer clicks on their own buttons and options.
    pub(super) fn handle_overlay_mouse(&mut self, mouse: MouseEvent) {
        match self.overlay.take() {
            Some(DockerOverlay::ConfirmRemove { target, question }) => {
                match question.handle_mouse(mouse) {
                    Some(Answer::Confirm) => self.start_remove(target),
                    Some(Answer::Cancel) => {}
                    None => self.overlay = Some(DockerOverlay::ConfirmRemove { target, question }),
                }
            }
            Some(DockerOverlay::ConfirmMarked { batch, question }) => {
                match question.handle_mouse(mouse) {
                    Some(Answer::Confirm) => self.start_marked(batch),
                    Some(Answer::Cancel) => {}
                    None => self.overlay = Some(DockerOverlay::ConfirmMarked { batch, question }),
                }
            }
            Some(DockerOverlay::Cleanup(mut dialog)) => match dialog.handle_mouse(mouse) {
                DialogOutcome::Stay => self.overlay = Some(DockerOverlay::Cleanup(dialog)),
                DialogOutcome::Cancel => {}
                DialogOutcome::Run => self.start_cleanup(dialog),
            },
            other => self.overlay = other,
        }
    }

    /// Asks to remove the marked entries of the view, or the selected one
    /// when nothing is marked; or explains in the footer why it cannot.
    /// Build cache records are not removed here.
    fn ask_remove(&mut self) {
        if !self.cursor(self.view).marked.is_empty() {
            self.ask_remove_marked();
            return;
        }
        let Some(target) = Removable::selected_in(self, self.view) else {
            return;
        };
        match target.removal_blocker() {
            Some(reason) => {
                self.status = Some(Status::Error(target.cannot(&reason)));
            }
            None => {
                self.overlay = Some(DockerOverlay::ConfirmRemove {
                    target,
                    question: Question::default(),
                });
            }
        }
    }

    fn ask_remove_marked(&mut self) {
        let view = self.view;
        let marked = &self.cursor(view).marked;
        let mut plan = CleanupPlan::default();
        let mut skipped = Vec::new();
        // In list order, so the dialog reads like the list.
        for index in 0..self.len(view) {
            let marked_here = self
                .key_at(view, index)
                .is_some_and(|key| marked.contains(&key));
            let Some(target) = Removable::at(self, view, index).filter(|_| marked_here) else {
                continue;
            };
            if let Some(reason) = target.removal_blocker() {
                skipped.push(format!("{}: {reason}", target.label()));
                continue;
            }
            match target {
                Removable::Image(image) => plan.images.push(image),
                Removable::Container(container) => plan.containers.push(container),
                Removable::Volume(volume) => plan.volumes.push(volume),
                Removable::BuildCache { .. } => {}
            }
        }
        if plan.is_empty() {
            let first = skipped.first().map_or("", String::as_str);
            let n = skipped.len();
            self.status = Some(Status::Error(match view {
                DockerView::Volumes => {
                    tr!("None of the {} marked volumes can be deleted: {}", n, first)
                }
                DockerView::Containers => {
                    tr!(
                        "None of the {} marked containers can be removed: {}",
                        n,
                        first
                    )
                }
                _ => tr!("None of the {} marked images can be removed: {}", n, first),
            }));
            return;
        }
        self.overlay = Some(DockerOverlay::ConfirmMarked {
            batch: MarkedBatch {
                view,
                plan,
                skipped,
            },
            question: Question::default(),
        });
    }

    /// Removes the marked entries in the background, like a cleanup.
    fn start_marked(&mut self, batch: MarkedBatch) {
        let (title, action) = match batch.view {
            DockerView::Volumes => (tr!("Delete volumes"), tr!("Deleting")),
            DockerView::Containers => (tr!("Remove containers"), tr!("Removing")),
            _ => (tr!("Remove images"), tr!("Removing")),
        };
        match CleanupJob::start(batch.plan, title, action) {
            Ok(job) => self.overlay = Some(DockerOverlay::CleaningUp(job)),
            Err(e) => self.status = Some(Status::Error(tr!("Cannot start the removal: {}", e))),
        }
    }

    fn start_remove(&mut self, target: Removable) {
        let (tx, rx) = mpsc::channel();
        let job_target = target.clone();
        let spawned = thread::Builder::new()
            .name("docker-rm".into())
            .spawn(move || {
                let _ = tx.send(job_target.remove());
            });
        match spawned {
            Ok(_) => {
                self.overlay = Some(DockerOverlay::Removing(RemoveJob {
                    target,
                    started: Instant::now(),
                    rx,
                }));
            }
            Err(e) => self.status = Some(Status::Error(target.cannot(&e))),
        }
    }

    /// Drops a removed entry from its list at once, without waiting for the
    /// next read: the entry below slides into the selected row.
    fn forget(&mut self, target: &Removable) {
        let Some(snapshot) = &mut self.snapshot else {
            return;
        };
        match target {
            Removable::Image(image) => snapshot.images.retain(|i| i.id != image.id),
            Removable::Container(container) => {
                snapshot.containers.retain(|c| c.id != container.id);
            }
            Removable::Volume(volume) => snapshot.volumes.retain(|v| v.name != volume.name),
            Removable::BuildCache { .. } => snapshot
                .build_cache
                .retain(|r| r.status() != CacheStatus::Reclaimable),
        }
        let view = target.view();
        let len = self.len(view);
        let cursor = self.cursor_mut(view);
        cursor.select(cursor.selected, len);
    }

    /// Applies the result of a finished removal, if any.
    fn check_removal(&mut self) {
        let result = match &self.overlay {
            Some(DockerOverlay::Removing(job)) => match job.rx.try_recv() {
                Ok(result) => result,
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => {
                    Err(tr!("the operation stopped unexpectedly").into())
                }
            },
            _ => return,
        };
        let Some(DockerOverlay::Removing(job)) = self.overlay.take() else {
            return;
        };
        match result {
            Ok(detail) => {
                self.forget(&job.target);
                let done = job.target.done();
                self.status = Some(Status::Info(match detail {
                    Some(detail) => format!("{done}: {detail}"),
                    None => done,
                }));
            }
            Err(e) => {
                let reason = e.lines().next().unwrap_or_default();
                self.status = Some(Status::Error(job.target.failed(reason)));
            }
        }
        // Totals and the other lists change: an image or a volume may now be
        // unused. A failed image removal may still have removed some tags.
        self.refresh();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn container(id: &str, state: &str) -> Container {
        Container {
            id: id.into(),
            name: format!("c-{id}"),
            state: state.into(),
            ..Container::default()
        }
    }

    #[test]
    fn removal_targets_follow_the_view() {
        let mut tab = DockerTab {
            snapshot: Some(Snapshot {
                containers: vec![container("a", "running"), container("b", "exited")],
                ..Snapshot::default()
            }),
            ..DockerTab::default()
        };
        assert!(Removable::selected_in(&tab, DockerView::BuildCache).is_none());
        assert!(
            Removable::selected_in(&tab, DockerView::Images).is_none(),
            "no images"
        );

        // The running container is refused, with the reason in the footer.
        tab.view = DockerView::Containers;
        tab.ask_remove();
        assert!(tab.overlay.is_none());
        assert!(
            matches!(&tab.status, Some(Status::Error(e)) if e.contains("c-a") && e.contains("stop it first"))
        );

        tab.containers.selected = 1;
        tab.ask_remove();
        assert!(
            matches!(&tab.overlay, Some(DockerOverlay::ConfirmRemove { target: Removable::Container(c), .. }) if c.id == "b")
        );
    }

    #[test]
    fn forgetting_an_entry_keeps_the_selection_in_range() {
        let mut tab = DockerTab {
            snapshot: Some(Snapshot {
                containers: vec![container("a", "exited"), container("b", "exited")],
                ..Snapshot::default()
            }),
            ..DockerTab::default()
        };
        tab.containers.selected = 1;
        let target = Removable::Container(container("b", "exited"));
        tab.forget(&target);
        assert_eq!(tab.len(DockerView::Containers), 1);
        assert_eq!(tab.containers.selected, 0);
        assert_eq!(target.label(), "c-b");
    }

    fn record(id: &str, size: u64, shared: bool) -> CacheRecord {
        CacheRecord {
            id: id.into(),
            size: Some(size),
            shared,
            ..CacheRecord::default()
        }
    }

    #[test]
    fn prune_covers_only_reclaimable_records() {
        let mut tab = DockerTab {
            view: DockerView::BuildCache,
            snapshot: Some(Snapshot {
                build_cache: vec![
                    record("a", 11_000_000, false),
                    record("b", 9_000_000, true),
                    record("c", 63, false),
                ],
                ..Snapshot::default()
            }),
            ..DockerTab::default()
        };
        tab.handle_key(KeyEvent::from(KeyCode::Char('p')));
        let Some(DockerOverlay::ConfirmRemove { target, .. }) = &tab.overlay else {
            panic!("no confirmation");
        };
        assert!(matches!(
            target,
            Removable::BuildCache {
                records: 2,
                size: 11_000_063
            }
        ));
        assert_eq!(target.done(), "Pruned the build cache");
        let target = target.clone();

        tab.forget(&target);
        let left: Vec<_> = tab.build_cache().iter().map(|r| r.id.as_str()).collect();
        assert_eq!(left, ["b"], "the shared record stays");
    }

    #[test]
    fn nothing_to_prune_and_no_single_removal() {
        let mut tab = DockerTab {
            view: DockerView::BuildCache,
            snapshot: Some(Snapshot {
                build_cache: vec![record("b", 9_000_000, true)],
                ..Snapshot::default()
            }),
            ..DockerTab::default()
        };
        tab.handle_key(KeyEvent::from(KeyCode::Char('p')));
        assert!(tab.overlay.is_none());
        assert!(matches!(&tab.status, Some(Status::Error(e)) if e.starts_with("Nothing to prune")));

        tab.handle_key(KeyEvent::from(KeyCode::Char('d')));
        assert!(tab.overlay.is_none());
        assert!(matches!(&tab.status, Some(Status::Error(e)) if e.contains("p prunes")));
    }

    #[test]
    fn cleanup_with_nothing_to_remove_stays_open() {
        let mut tab = DockerTab {
            snapshot: Some(Snapshot {
                containers: vec![container("a", "running")],
                ..Snapshot::default()
            }),
            ..DockerTab::default()
        };
        tab.handle_key(KeyEvent::from(KeyCode::Char('c')));
        assert!(matches!(tab.overlay, Some(DockerOverlay::Cleanup(_))));

        // Nothing ticked yet.
        tab.handle_overlay_key(KeyEvent::from(KeyCode::Char('y')));
        let Some(DockerOverlay::Cleanup(dialog)) = &tab.overlay else {
            panic!("the dialog closed");
        };
        assert_eq!(dialog.notice, Some("Tick at least one option first."));

        // The only container is running: ticking containers removes nothing.
        tab.handle_overlay_key(KeyEvent::from(KeyCode::Char('2')));
        tab.handle_overlay_key(KeyEvent::from(KeyCode::Char('y')));
        let Some(DockerOverlay::Cleanup(dialog)) = &tab.overlay else {
            panic!("the dialog closed");
        };
        assert_eq!(
            dialog.notice,
            Some("Nothing to remove with what is ticked.")
        );

        tab.handle_overlay_key(KeyEvent::from(KeyCode::Esc));
        assert!(tab.overlay.is_none());
    }

    #[test]
    fn marked_entries_are_removed_together() {
        let mut tab = DockerTab {
            view: DockerView::Containers,
            snapshot: Some(Snapshot {
                containers: vec![
                    container("a", "exited"),
                    container("b", "running"),
                    container("c", "created"),
                    container("d", "exited"),
                ],
                ..Snapshot::default()
            }),
            ..DockerTab::default()
        };
        // Space marks and moves down: marks a, b and c.
        for _ in 0..3 {
            tab.handle_key(KeyEvent::from(KeyCode::Char(' ')));
        }
        assert_eq!(tab.containers.selected, 3);
        assert_eq!(tab.containers.marked.len(), 3);

        tab.handle_key(KeyEvent::from(KeyCode::Char('d')));
        let Some(DockerOverlay::ConfirmMarked { batch, .. }) = &tab.overlay else {
            panic!("no confirmation for the marked containers");
        };
        let ids: Vec<_> = batch
            .plan
            .containers
            .iter()
            .map(|c| c.id.as_str())
            .collect();
        assert_eq!(ids, ["a", "c"], "the running one is skipped");
        assert_eq!(batch.skipped, ["c-b: it is running; stop it first"]);

        // Esc in the dialog cancels; Esc outside unmarks.
        tab.handle_overlay_key(KeyEvent::from(KeyCode::Esc));
        assert!(tab.overlay.is_none());
        assert!(tab.clear_marks());
        assert!(!tab.clear_marks(), "nothing left to unmark");
    }

    #[test]
    fn nothing_removable_among_the_marked() {
        let mut tab = DockerTab {
            view: DockerView::Containers,
            snapshot: Some(Snapshot {
                containers: vec![container("b", "running")],
                ..Snapshot::default()
            }),
            ..DockerTab::default()
        };
        tab.handle_key(KeyEvent::from(KeyCode::Char(' ')));
        tab.handle_key(KeyEvent::from(KeyCode::Char('d')));
        assert!(tab.overlay.is_none());
        assert!(matches!(&tab.status, Some(Status::Error(e))
            if e == "None of the 1 marked containers can be removed: c-b: it is running; stop it first"));
    }

    #[test]
    fn enter_confirms_the_focused_button() {
        let mut tab = DockerTab {
            view: DockerView::Containers,
            snapshot: Some(Snapshot {
                containers: vec![container("a", "exited")],
                ..Snapshot::default()
            }),
            ..DockerTab::default()
        };
        tab.handle_key(KeyEvent::from(KeyCode::Char('d')));
        // Moving the focus to Cancel and pressing Enter closes the dialog.
        tab.handle_overlay_key(KeyEvent::from(KeyCode::Right));
        assert!(matches!(
            tab.overlay,
            Some(DockerOverlay::ConfirmRemove { .. })
        ));
        tab.handle_overlay_key(KeyEvent::from(KeyCode::Enter));
        assert!(tab.overlay.is_none());
        assert!(tab.containers().len() == 1, "nothing removed");
    }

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
