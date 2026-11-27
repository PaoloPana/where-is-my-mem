//! The disk tab once the scan is done: navigation, size modes and moving
//! entries to the trash.

use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread;
use std::time::{Duration, Instant};

use ratatui::crossterm::event::{KeyCode, KeyEvent, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::{Position, Rect};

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
    /// Waiting for the user to confirm moving an entry to the trash.
    ConfirmTrash { id: NodeId, path: PathBuf },
    /// An entry is being moved to the trash on a background thread.
    Trashing(TrashJob),
}

/// Moving to the trash is usually a rename, but across filesystems it
/// becomes a copy, so it runs off the UI thread.
pub struct TrashJob {
    pub id: NodeId,
    pub path: PathBuf,
    pub started: Instant,
    rx: Receiver<Result<(), String>>,
}

pub enum Status {
    Info(String),
    Error(String),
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
            _ => {}
        }
    }

    pub(super) fn handle_overlay_key(&mut self, key: KeyEvent) {
        match self.overlay.take() {
            // Only an explicit `y` confirms; any other key cancels.
            Some(Overlay::ConfirmTrash { id, path }) => {
                if matches!(key.code, KeyCode::Char('y' | 'Y')) {
                    self.start_trash(id, path);
                }
            }
            // Keys are ignored until the move is over.
            busy @ Some(Overlay::Trashing(_)) => self.overlay = busy,
            None => {}
        }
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
            MouseEventKind::Down(MouseButton::Left) => self.click(pos),
            MouseEventKind::Down(MouseButton::Right) if over_contents => self.go_up(),
            _ => return,
        }
        self.status = None;
    }

    fn click(&mut self, pos: Position) {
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
        if self.clicks.click(self.entries()[index]) {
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

    fn ask_trash(&mut self) {
        if let Some(id) = self.selected_id() {
            let path = self.tree.path(id);
            self.overlay = Some(Overlay::ConfirmTrash { id, path });
        }
    }

    fn start_trash(&mut self, id: NodeId, path: PathBuf) {
        let (tx, rx) = mpsc::channel();
        let target = path.clone();
        let spawned = thread::Builder::new().name("trash".into()).spawn(move || {
            let _ = tx.send(trash::delete(&target).map_err(|e| describe_trash_error(&e)));
        });
        match spawned {
            Ok(_) => {
                self.overlay = Some(Overlay::Trashing(TrashJob {
                    id,
                    path,
                    started: Instant::now(),
                    rx,
                }));
            }
            Err(e) => self.status = Some(Status::Error(format!("Cannot move to the trash: {e}"))),
        }
    }

    /// Applies the result of a finished move to the trash, if any.
    pub(super) fn check_trash(&mut self) {
        let result = match &self.overlay {
            Some(Overlay::Trashing(job)) => match job.rx.try_recv() {
                Ok(result) => result,
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => Err("the operation stopped unexpectedly".into()),
            },
            _ => return,
        };
        let Some(Overlay::Trashing(job)) = self.overlay.take() else {
            return;
        };
        // The entry was just selected, so its name is enough context.
        let name = job.path.file_name().map_or_else(
            || job.path.display().to_string(),
            |n| n.to_string_lossy().into_owned(),
        );
        match result {
            Ok(()) => {
                let size = self.tree.node(job.id).size(self.mode);
                self.extensions
                    .remove_subtree(&self.tree, job.id, self.mode);
                self.tree.detach(job.id, self.mode);
                self.treemap = None;
                // The next entry slides into the selected row; stay in range.
                self.select(self.selected);
                self.status = Some(Status::Info(format!(
                    "Moved {name} to the trash ({})",
                    human_size(size)
                )));
            }
            Err(e) => {
                self.status = Some(Status::Error(format!(
                    "Could not move {name} to the trash: {e}"
                )));
            }
        }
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
    use super::describe_trash_error;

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
