//! The disk tab once the scan is done: navigation, size modes, marking
//! entries and moving them to the trash.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread;
use std::time::{Duration, Instant};

use ratatui::crossterm::event::{
    KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::layout::{Position, Rect};

use super::Status;
use super::dialog::{Answer, Question};
use super::mouse::{ClickTracker, WHEEL_STEP, row_at};
use crate::extensions::ExtensionTable;
use crate::format::human_size;
use crate::tree::{NodeId, SizeMode, Tree};
use crate::ui::treemap_view::TreemapCache;

/// State of the browsing screen once the scan is done.
pub struct Browser {
    pub tree: Tree,
    pub extensions: ExtensionTable,
    pub mode: SizeMode,
    /// Directory whose contents are listed and drawn.
    pub current: NodeId,
    /// Index of the selected entry among `current`'s children.
    pub selected: usize,
    /// First visible row of the list; kept up to date by the renderer.
    pub list_offset: usize,
    /// Number of visible rows in the list, as of the last render.
    pub list_height: usize,
    pub scan_time: Duration,
    pub scan_errors: u64,
    pub treemap: Option<TreemapCache>,
    /// Dialog shown on top of the screen; it receives all keys while open.
    pub overlay: Option<Overlay>,
    /// Outcome of the last action, shown in the footer until the next key.
    pub status: Option<Status>,
    /// Where clickable elements were last drawn; kept up to date by the renderer.
    pub hitboxes: DiskHitboxes,
    /// Entries marked to act on together, in any folder.
    pub marked: HashSet<NodeId>,
    clicks: ClickTracker<NodeId>,
}

#[derive(Debug, Default)]
pub struct DiskHitboxes {
    /// The list rows, below the column headers.
    pub rows: Rect,
    pub treemap: Rect,
    /// Each folder of the path in the header.
    pub path: Vec<(Rect, NodeId)>,
}

pub enum Overlay {
    /// Waiting for the user to confirm moving entries to the trash.
    ConfirmTrash {
        items: Vec<TrashItem>,
        question: Question,
    },
    /// Entries are being moved to the trash on a background thread.
    Trashing(TrashJob),
}

#[derive(Debug, Clone)]
pub struct TrashItem {
    pub id: NodeId,
    pub path: PathBuf,
}

/// Moving to the trash is usually a rename, but across filesystems it
/// becomes a copy, so it runs off the UI thread.
pub struct TrashJob {
    pub items: Vec<TrashItem>,
    pub started: Instant,
    done: Arc<AtomicUsize>,
    rx: Receiver<Vec<Result<(), String>>>,
}

impl TrashJob {
    /// Entries handled so far.
    pub fn done(&self) -> usize {
        self.done.load(Ordering::Relaxed)
    }
}

impl Browser {
    pub(super) fn new(
        tree: Tree,
        extensions: ExtensionTable,
        mode: SizeMode,
        scan_time: Duration,
        scan_errors: u64,
    ) -> Self {
        Browser {
            current: tree.root(),
            tree,
            extensions,
            mode,
            selected: 0,
            list_offset: 0,
            list_height: 1,
            scan_time,
            scan_errors,
            treemap: None,
            overlay: None,
            status: None,
            hitboxes: DiskHitboxes::default(),
            marked: HashSet::new(),
            clicks: ClickTracker::default(),
        }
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
            KeyCode::Enter | KeyCode::Right | KeyCode::Char('l') => self.enter_selected(),
            KeyCode::Backspace | KeyCode::Left | KeyCode::Char('h') => self.go_up(),
            KeyCode::Char('a') => self.toggle_mode(),
            KeyCode::Char('d') | KeyCode::Delete => self.ask_trash(),
            KeyCode::Char(' ') => {
                if let Some(id) = self.selected_id() {
                    self.toggle_mark(id);
                    self.select(self.selected.saturating_add(1));
                }
            }
            _ => {}
        }
    }

    pub(super) fn handle_overlay_key(&mut self, key: KeyEvent) {
        match self.overlay.take() {
            Some(Overlay::ConfirmTrash {
                items,
                mut question,
            }) => match question.handle_key(key) {
                Some(Answer::Confirm) => self.start_trash(items),
                Some(Answer::Cancel) => {}
                None => self.overlay = Some(Overlay::ConfirmTrash { items, question }),
            },
            // Keys are ignored until the move is over.
            busy @ Some(Overlay::Trashing(_)) => self.overlay = busy,
            None => {}
        }
    }

    /// In the confirmation, a click on a button answers; any other click
    /// is ignored.
    pub(super) fn handle_overlay_mouse(&mut self, mouse: MouseEvent) {
        let answer = match &self.overlay {
            Some(Overlay::ConfirmTrash { question, .. }) => question.handle_mouse(mouse),
            _ => None,
        };
        match answer {
            Some(Answer::Confirm) => {
                if let Some(Overlay::ConfirmTrash { items, .. }) = self.overlay.take() {
                    self.start_trash(items);
                }
            }
            Some(Answer::Cancel) => self.overlay = None,
            None => {}
        }
    }

    fn toggle_mark(&mut self, id: NodeId) {
        if !self.marked.remove(&id) {
            self.marked.insert(id);
        }
    }

    /// Unmarks everything; false if nothing was marked.
    pub(super) fn clear_marks(&mut self) -> bool {
        let had_marks = !self.marked.is_empty();
        self.marked.clear();
        had_marks
    }

    /// Wheel scrolls, a click selects, a double click opens a folder, a
    /// right click goes up, and a click on the path goes to that folder.
    pub(super) fn handle_mouse(&mut self, mouse: MouseEvent) {
        let pos = Position::new(mouse.column, mouse.row);
        let over_contents = self.hitboxes.rows.contains(pos) || self.hitboxes.treemap.contains(pos);
        match mouse.kind {
            MouseEventKind::ScrollDown if over_contents => {
                self.select(self.selected.saturating_add(WHEEL_STEP));
            }
            MouseEventKind::ScrollUp if over_contents => {
                self.select(self.selected.saturating_sub(WHEEL_STEP));
            }
            MouseEventKind::Down(MouseButton::Left) => {
                self.click(pos, mouse.modifiers.contains(KeyModifiers::CONTROL));
            }
            MouseEventKind::Down(MouseButton::Right) if over_contents => self.go_up(),
            _ => return,
        }
        self.status = None;
    }

    /// Selects the entry under `pos`, or toggles its mark with `mark`; a
    /// double click opens a folder.
    fn click(&mut self, pos: Position, mark: bool) {
        if let Some(&(_, folder)) = self
            .hitboxes
            .path
            .iter()
            .find(|(area, _)| area.contains(pos))
        {
            self.go_to_ancestor(folder);
            return;
        }
        let len = self.entries().len();
        let Some(index) = row_at(self.hitboxes.rows, self.list_offset, len, pos)
            .or_else(|| self.treemap_entry_at(pos))
        else {
            return;
        };
        self.selected = index;
        let id = self.entries()[index];
        if mark {
            self.toggle_mark(id);
        } else if self.clicks.click(id) {
            self.enter_selected();
        }
    }

    /// Index of the entry whose rectangle in the treemap covers `pos`.
    fn treemap_entry_at(&self, pos: Position) -> Option<usize> {
        let area = self.hitboxes.treemap;
        if !area.contains(pos) {
            return None;
        }
        let cache = self.treemap.as_ref()?;
        cache.entry_at(
            self.current,
            self.mode,
            usize::from(pos.x - area.x),
            usize::from(pos.y - area.y),
        )
    }

    pub fn entries(&self) -> &[NodeId] {
        self.tree.children(self.current)
    }

    pub fn selected_id(&self) -> Option<NodeId> {
        self.entries().get(self.selected).copied()
    }

    fn select(&mut self, index: usize) {
        self.selected = index.min(self.entries().len().saturating_sub(1));
    }

    fn enter_selected(&mut self) {
        if let Some(id) = self.selected_id().filter(|&id| self.tree.node(id).is_dir()) {
            self.current = id;
            self.selected = 0;
            self.list_offset = 0;
        }
    }

    fn go_up(&mut self) {
        if let Some(parent) = self.tree.node(self.current).parent {
            self.go_to_ancestor(parent);
        }
    }

    /// Shows `ancestor`, a folder above the current one, with the entry that
    /// leads back to where we were selected. Does nothing for other nodes.
    fn go_to_ancestor(&mut self, ancestor: NodeId) {
        let mut came_from = self.current;
        while let Some(parent) = self.tree.node(came_from).parent {
            if parent == ancestor {
                self.current = ancestor;
                self.selected = self
                    .entries()
                    .iter()
                    .position(|&id| id == came_from)
                    .unwrap_or(0);
                return;
            }
            came_from = parent;
        }
    }

    fn toggle_mode(&mut self) {
        let selected = self.selected_id();
        self.mode = self.mode.toggled();
        self.tree.sort(self.mode);
        self.extensions.sort(self.mode);
        if let Some(id) = selected {
            self.selected = self.entries().iter().position(|&e| e == id).unwrap_or(0);
        }
    }

    /// Asks to move the marked entries to the trash, or the selected one
    /// when nothing is marked.
    fn ask_trash(&mut self) {
        let items = if self.marked.is_empty() {
            self.selected_id()
                .map(|id| TrashItem {
                    id,
                    path: self.tree.path(id),
                })
                .into_iter()
                .collect()
        } else {
            self.marked_items()
        };
        if !items.is_empty() {
            self.overlay = Some(Overlay::ConfirmTrash {
                items,
                question: Question::default(),
            });
        }
    }

    /// The marked entries still in the tree, sorted by path, without those
    /// inside a marked folder: they go with it.
    fn marked_items(&self) -> Vec<TrashItem> {
        let mut items: Vec<TrashItem> = self
            .marked
            .iter()
            .copied()
            .filter(|&id| self.tree.is_attached(id) && !self.tree.has_ancestor_in(id, &self.marked))
            .map(|id| TrashItem {
                id,
                path: self.tree.path(id),
            })
            .collect();
        items.sort_by(|a, b| a.path.cmp(&b.path));
        items
    }

    fn start_trash(&mut self, items: Vec<TrashItem>) {
        let (tx, rx) = mpsc::channel();
        let done = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&done);
        let paths: Vec<PathBuf> = items.iter().map(|item| item.path.clone()).collect();
        let spawned = thread::Builder::new().name("trash".into()).spawn(move || {
            let results = paths
                .iter()
                .map(|path| {
                    let result = trash::delete(path).map_err(|e| describe_trash_error(&e));
                    counter.fetch_add(1, Ordering::Relaxed);
                    result
                })
                .collect();
            let _ = tx.send(results);
        });
        match spawned {
            Ok(_) => {
                self.overlay = Some(Overlay::Trashing(TrashJob {
                    items,
                    started: Instant::now(),
                    done,
                    rx,
                }));
            }
            Err(e) => self.status = Some(Status::Error(format!("Cannot move to the trash: {e}"))),
        }
    }

    /// Applies the result of a finished move to the trash, if any.
    pub(super) fn check_trash(&mut self) {
        let results = match &self.overlay {
            Some(Overlay::Trashing(job)) => match job.rx.try_recv() {
                Ok(results) => results,
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => {
                    vec![Err("the operation stopped unexpectedly".to_owned()); job.items.len()]
                }
            },
            _ => return,
        };
        let Some(Overlay::Trashing(job)) = self.overlay.take() else {
            return;
        };

        let mut moved = Vec::new();
        let mut failures = Vec::new();
        let mut freed = 0;
        for (item, result) in job.items.iter().zip(results) {
            match result {
                Ok(()) => {
                    freed += self.tree.node(item.id).size(self.mode);
                    self.extensions
                        .remove_subtree(&self.tree, item.id, self.mode);
                    self.tree.detach(item.id, self.mode);
                    moved.push(item.path.as_path());
                }
                Err(e) => failures.push((item.path.as_path(), e)),
            }
        }
        if !moved.is_empty() {
            self.treemap = None;
            // What went no longer needs a mark; what failed stays marked.
            let tree = &self.tree;
            self.marked.retain(|&id| tree.is_attached(id));
            self.leave_detached_folders();
        }
        // The next entry slides into the selected row; stay in range.
        self.select(self.selected);
        self.status = Some(trash_summary(&moved, &failures, freed));
    }

    /// After a marked folder was moved to the trash while browsing inside
    /// it, shows the closest folder that is still there.
    fn leave_detached_folders(&mut self) {
        let mut moved_out = false;
        while !self.tree.is_attached(self.current) {
            match self.tree.node(self.current).parent {
                Some(parent) => self.current = parent,
                None => break,
            }
            moved_out = true;
        }
        if moved_out {
            self.selected = 0;
            self.list_offset = 0;
        }
    }
}

/// The last path component, for messages about an entry just chosen.
fn file_name(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    )
}

/// How a move to the trash went, for the footer.
fn trash_summary(moved: &[&Path], failures: &[(&Path, String)], freed: u64) -> Status {
    let size = human_size(freed);
    let done = match moved {
        [] => None,
        [one] => Some(format!("Moved {} to the trash ({size})", file_name(one))),
        many => Some(format!("Moved {} items to the trash ({size})", many.len())),
    };
    match (done, failures) {
        (Some(done), []) => Status::Info(done),
        (None, [(path, e)]) => Status::Error(format!(
            "Could not move {} to the trash: {e}",
            file_name(path)
        )),
        (done, [(path, e), rest @ ..]) => {
            let failed = if rest.is_empty() {
                "1 failed".to_owned()
            } else {
                format!("{} failed, first", rest.len() + 1)
            };
            let prefix = done.map_or_else(String::new, |d| format!("{d}; "));
            Status::Error(format!("{prefix}{failed}: {}: {e}", file_name(path)))
        }
        (None, []) => Status::Info("Nothing was moved".to_owned()),
    }
}

/// Short reason for a failed move to the trash. The crate's own `Display`
/// dumps the whole error structure, which does not fit in the footer.
fn describe_trash_error(error: &trash::Error) -> String {
    match error {
        #[cfg(all(
            unix,
            not(target_os = "macos"),
            not(target_os = "ios"),
            not(target_os = "android")
        ))]
        trash::Error::FileSystem { source, .. } => source.to_string(),
        trash::Error::Os { description, .. } | trash::Error::Unknown { description } => {
            description.clone()
        }
        trash::Error::TargetedRoot => "a filesystem root cannot be moved to the trash".into(),
        trash::Error::CouldNotAccess { target } => format!("cannot access {target}"),
        other => format!("{other:?}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(status: Status) -> String {
        match status {
            Status::Info(t) => format!("info: {t}"),
            Status::Error(t) => format!("error: {t}"),
        }
    }

    #[test]
    fn trash_summaries() {
        let a = Path::new("/data/a.iso");
        let b = Path::new("/data/photos");
        assert_eq!(
            text(trash_summary(&[a], &[], 2048)),
            "info: Moved a.iso to the trash (2.0 KiB)"
        );
        assert_eq!(
            text(trash_summary(&[a, b], &[], 2048)),
            "info: Moved 2 items to the trash (2.0 KiB)"
        );
        assert_eq!(
            text(trash_summary(&[], &[(a, "no such file".into())], 0)),
            "error: Could not move a.iso to the trash: no such file"
        );
        assert_eq!(
            text(trash_summary(&[a], &[(b, "denied".into())], 1024)),
            "error: Moved a.iso to the trash (1.0 KiB); 1 failed: photos: denied"
        );
        assert_eq!(
            text(trash_summary(&[], &[(a, "x".into()), (b, "y".into())], 0)),
            "error: 2 failed, first: a.iso: x"
        );
    }

    #[test]
    fn trash_errors_are_short() {
        let unknown = trash::Error::Unknown {
            description: "no trash available".into(),
        };
        assert_eq!(describe_trash_error(&unknown), "no trash available");
        assert_eq!(
            describe_trash_error(&trash::Error::TargetedRoot),
            "a filesystem root cannot be moved to the trash"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn filesystem_errors_show_the_io_reason() {
        let error = trash::Error::FileSystem {
            path: "/missing".into(),
            source: std::io::Error::from(std::io::ErrorKind::NotFound),
        };
        assert_eq!(describe_trash_error(&error), "entity not found");
    }
}
