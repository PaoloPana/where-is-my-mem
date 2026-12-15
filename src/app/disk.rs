//! The disk tab: navigation, size modes, marking entries and moving them
//! to the trash, while the scan fills the tree and after, and reading
//! folders again.

mod highlight;
mod rescan;

pub use rescan::Rescan;

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread;
use std::time::Instant;

use anyhow::Result;
use ratatui::crossterm::event::{
    KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::layout::{Position, Rect};

use super::Status;
use super::dialog::{Answer, Question};
use super::mouse::{ClickTracker, WHEEL_STEP, row_at};
use super::scanning::{Received, ScanJob, ScanState};
use crate::extensions::ExtensionTable;
use crate::format::human_size;
use crate::i18n::tr;
use crate::scan::ScanOptions;
use crate::settings::DeleteMethod;
use crate::tree::{NodeId, SizeMode, Tree};
use crate::ui::treemap_view::TreemapCache;

/// State of the disk tab, from the start of the scan.
pub struct Browser {
    pub tree: Tree,
    pub extensions: ExtensionTable,
    pub mode: SizeMode,
    /// What `d` does: move to the trash or delete for good.
    pub delete: DeleteMethod,
    /// Directory whose contents are listed and drawn.
    pub current: NodeId,
    /// Index of the selected entry among `current`'s children.
    pub selected: usize,
    /// Whether the user chose the selected entry, rather than it being the
    /// first one of the folder. While the scan runs, a chosen entry stays
    /// selected wherever sorting moves it; otherwise the first, largest,
    /// entry is.
    selection_chosen: bool,
    /// First visible row of the list; kept up to date by the renderer.
    pub list_offset: usize,
    /// Number of visible rows in the list, as of the last render.
    pub list_height: usize,
    pub scan: ScanState,
    /// A folder being read again, once the scan is over.
    pub rescan: Option<Rescan>,
    /// How the scan was run, to read folders again the same way.
    opts: ScanOptions,
    threads: Option<usize>,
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
    /// Extension whose files the treemap highlights, dimming the others.
    pub highlight: Option<String>,
    /// Whether the navigation keys move in the extensions table, whose
    /// highlighted row is its cursor, rather than in the folder list.
    pub extensions_focused: bool,
    /// First visible row of the extensions table; kept up to date by the renderer.
    pub ext_offset: usize,
    /// Number of visible rows in the extensions table, as of the last render.
    pub ext_height: usize,
    highlight_total: Option<highlight::CountedTotal>,
}

#[derive(Debug, Default)]
pub struct DiskHitboxes {
    /// The list rows, below the column headers.
    pub rows: Rect,
    pub treemap: Rect,
    /// The rows of the extensions table, below its column headers.
    pub extensions: Rect,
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
    /// Whether the entries go to the trash or are deleted for good.
    pub method: DeleteMethod,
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
    /// Starts scanning `root` in the background; the tree fills up as the
    /// scan goes.
    pub(super) fn start(
        root: &Path,
        opts: ScanOptions,
        mode: SizeMode,
        threads: Option<usize>,
    ) -> Result<Self> {
        let (tree, job) = ScanJob::start(root, opts.clone(), threads)?;
        let mut browser = Browser::new(tree, ScanState::Running(job), mode);
        browser.opts = opts;
        browser.threads = threads;
        Ok(browser)
    }

    fn new(tree: Tree, scan: ScanState, mode: SizeMode) -> Self {
        Browser {
            current: tree.root(),
            tree,
            extensions: ExtensionTable::default(),
            mode,
            delete: DeleteMethod::default(),
            selected: 0,
            selection_chosen: false,
            list_offset: 0,
            list_height: 1,
            scan,
            rescan: None,
            opts: ScanOptions::default(),
            threads: None,
            treemap: None,
            overlay: None,
            status: None,
            hitboxes: DiskHitboxes::default(),
            marked: HashSet::new(),
            clicks: ClickTracker::default(),
            highlight: None,
            extensions_focused: false,
            ext_offset: 0,
            ext_height: 1,
            highlight_total: None,
        }
    }

    pub fn is_scanning(&self) -> bool {
        matches!(self.scan, ScanState::Running(_))
    }

    /// The scan or rescan still reading the folder `id` or a folder below
    /// it, if any.
    pub fn reading(&self, id: NodeId) -> Option<&ScanJob> {
        let scan = match &self.scan {
            ScanState::Running(job) => Some(job),
            ScanState::Done { .. } => None,
        };
        scan.into_iter()
            .chain(self.rescan.as_ref().map(|rescan| &rescan.job))
            .find(|job| job.is_reading(id))
    }

    /// Whether the scan or a rescan found more than has been added to the
    /// tree yet.
    pub(super) fn scan_is_behind(&self) -> bool {
        matches!(&self.scan, ScanState::Running(job) if job.is_behind())
            || self.rescan.as_ref().is_some_and(|r| r.job.is_behind())
    }

    /// Adds what the scan or a rescan found since the last call, re-sorts
    /// what grew and keeps the current folder, the selected entry and the
    /// marks. Fails only if the scan thread crashed.
    pub(super) fn check_scan(&mut self) -> Result<()> {
        self.check_rescan()?;
        let ScanState::Running(job) = &mut self.scan else {
            return Ok(());
        };
        let finished = match job.receive(&mut self.tree, &mut self.extensions)? {
            Received::Nothing => return Ok(()),
            Received::Some => None,
            Received::Finished => Some(ScanState::Done {
                time: job.started.elapsed(),
                errors: job.errors(),
                entries: self.tree.len() as u64,
            }),
        };
        self.show_growth();
        if let Some(done) = finished {
            self.scan = done;
        }
        Ok(())
    }

    /// Re-sorts the folders that grew since the last call, keeping a
    /// chosen entry selected, and drops the treemap if what it shows
    /// changed: the current folder's contents or the extension colours.
    fn show_growth(&mut self) {
        // New entries were appended: the indices of the others still hold.
        let selected = self.selected_id();
        let colors: Vec<String> = self.extensions.colored().map(str::to_owned).collect();
        let current_grew = self.tree.has_grown(self.current);

        self.tree.sort_grown(self.mode);
        self.extensions.sort(self.mode);

        let recolored = !self
            .extensions
            .colored()
            .eq(colors.iter().map(String::as_str));
        if current_grew || recolored {
            self.forget_treemap();
        }
        if self.selection_chosen
            && let Some(id) = selected
        {
            self.selected = self.position_of(id);
        }
    }

    /// Index of `id` among the current folder's entries, or 0.
    fn position_of(&self, id: NodeId) -> usize {
        self.entries().iter().position(|&e| e == id).unwrap_or(0)
    }

    pub(super) fn handle_key(&mut self, key: KeyEvent) {
        self.status = None;
        if self.extensions_focused && self.handle_extensions_key(key.code) {
            return;
        }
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
            KeyCode::Char('r') => self.rescan_selected(),
            KeyCode::Char('R') => self.start_rescan(self.current),
            KeyCode::Char('e') => self.toggle_extensions_focus(),
            KeyCode::Char('x') => self.highlight_selected_extension(),
            KeyCode::Char(' ') => {
                if let Some(id) = self.selected_id() {
                    self.toggle_mark(id);
                    self.select(self.selected.saturating_add(1));
                }
            }
            _ => {}
        }
    }

    /// The keys of the extensions table while it has the focus: the
    /// navigation keys move the highlight, Enter goes back to the folder
    /// list. False for the other keys, which act as usual.
    fn handle_extensions_key(&mut self, code: KeyCode) -> bool {
        match code {
            KeyCode::Up | KeyCode::Char('k') => {
                self.move_highlight(|rank, _| rank.saturating_sub(1))
            }
            KeyCode::Down | KeyCode::Char('j') => {
                self.move_highlight(|rank, _| rank.saturating_add(1));
            }
            KeyCode::PageUp => self.move_highlight(|rank, page| rank.saturating_sub(page)),
            KeyCode::PageDown => self.move_highlight(|rank, page| rank.saturating_add(page)),
            KeyCode::Home | KeyCode::Char('g') => self.highlight_row(0),
            KeyCode::End | KeyCode::Char('G') => self.highlight_row(usize::MAX),
            KeyCode::Enter => self.extensions_focused = false,
            _ => return false,
        }
        true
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

    /// Unmarks everything, including marks a rescan has yet to find
    /// again; false if nothing was marked.
    pub(super) fn clear_marks(&mut self) -> bool {
        let had_marks = !self.marked.is_empty();
        self.marked.clear();
        self.clear_pending_marks() || had_marks
    }

    /// Wheel scrolls, a click selects, a double click opens a folder, a
    /// right click goes up, and a click on the path goes to that folder.
    pub(super) fn handle_mouse(&mut self, mouse: MouseEvent) {
        let pos = Position::new(mouse.column, mouse.row);
        let over_contents = self.hitboxes.rows.contains(pos) || self.hitboxes.treemap.contains(pos);
        match mouse.kind {
            MouseEventKind::ScrollDown if self.scroll_extensions(pos, true) => {}
            MouseEventKind::ScrollUp if self.scroll_extensions(pos, false) => {}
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
        if self.click_extension(pos) {
            return;
        }
        let len = self.entries().len();
        let Some(index) = row_at(self.hitboxes.rows, self.list_offset, len, pos)
            .or_else(|| self.treemap_entry_at(pos))
        else {
            return;
        };
        self.selected = index;
        self.selection_chosen = true;
        self.extensions_focused = false;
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
        self.selection_chosen = true;
    }

    fn enter_selected(&mut self) {
        if let Some(id) = self.selected_id().filter(|&id| self.tree.node(id).is_dir()) {
            self.current = id;
            self.selected = 0;
            self.selection_chosen = false;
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
                self.selected = self.position_of(came_from);
                self.selection_chosen = true;
                return;
            }
            came_from = parent;
        }
    }

    /// Sorts everything by the other size. While the scan runs this is as
    /// correct as afterwards: the tree keeps both sizes of every entry, and
    /// what arrives next is sorted by the new mode.
    pub(super) fn toggle_mode(&mut self) {
        let selected = self.selected_id();
        self.mode = self.mode.toggled();
        self.tree.sort(self.mode);
        self.extensions.sort(self.mode);
        if let Some(id) = selected {
            self.selected = self.position_of(id);
        }
    }

    /// Asks to move the marked entries to the trash, or the selected one
    /// when nothing is marked.
    ///
    /// Refused while the scan or a rescan runs: the dialog would show
    /// partial sizes, and the scanner may still be reading the folders that
    /// would go.
    fn ask_trash(&mut self) {
        let refusal = match (self.is_scanning(), self.is_rescanning(), self.delete) {
            (true, _, DeleteMethod::Trash) => Some(tr!(
                "Wait for the scan to finish to move entries to the trash: sizes are still partial"
            )),
            (true, _, DeleteMethod::Permanent) => Some(tr!(
                "Wait for the scan to finish to delete entries: sizes are still partial"
            )),
            (false, true, DeleteMethod::Trash) => Some(tr!(
                "Wait for the rescan to finish to move entries to the trash: sizes are still partial"
            )),
            (false, true, DeleteMethod::Permanent) => Some(tr!(
                "Wait for the rescan to finish to delete entries: sizes are still partial"
            )),
            (false, false, _) => None,
        };
        if let Some(refusal) = refusal {
            self.status = Some(Status::Error(refusal.to_owned()));
            return;
        }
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
        let method = self.delete;
        let spawned = thread::Builder::new().name("trash".into()).spawn(move || {
            let results = paths
                .iter()
                .map(|path| {
                    let result = match method {
                        DeleteMethod::Trash => {
                            trash::delete(path).map_err(|e| describe_trash_error(&e))
                        }
                        DeleteMethod::Permanent => delete_permanently(path),
                    };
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
                    method,
                    started: Instant::now(),
                    done,
                    rx,
                }));
            }
            Err(e) => self.status = Some(Status::Error(tr!("Cannot start: {}", e))),
        }
    }

    /// Applies the result of a finished move to the trash, if any.
    pub(super) fn check_trash(&mut self) {
        let results = match &self.overlay {
            Some(Overlay::Trashing(job)) => match job.rx.try_recv() {
                Ok(results) => results,
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => {
                    vec![Err(tr!("the operation stopped unexpectedly").to_owned()); job.items.len()]
                }
            },
            _ => return,
        };
        let Some(Overlay::Trashing(job)) = self.overlay.take() else {
            return;
        };

        let mut moved = Vec::new();
        let mut failures = Vec::new();
        let mut orphans = Vec::new();
        let total_before = self.tree.node(self.tree.root()).size(self.mode);
        for (item, result) in job.items.iter().zip(results) {
            match result {
                Ok(()) => {
                    self.extensions
                        .remove_subtree(&self.tree, item.id, self.mode);
                    orphans.extend(self.tree.detach(item.id, self.mode));
                    moved.push(item.path.as_path());
                }
                Err(e) => failures.push((item.path.as_path(), e)),
            }
        }
        // A file still linked elsewhere in the tree is counted there now.
        for id in self.tree.settle_links(orphans) {
            let node = self.tree.node(id);
            self.extensions
                .add_size(node.name, node.apparent, node.disk);
        }
        self.tree.sort_grown(self.mode);
        self.extensions.sort(self.mode);
        let freed = total_before - self.tree.node(self.tree.root()).size(self.mode);
        if !moved.is_empty() {
            self.forget_treemap();
            // What went no longer needs a mark; what failed stays marked.
            let tree = &self.tree;
            self.marked.retain(|&id| tree.is_attached(id));
            self.leave_detached_folders();
            self.drop_vanished_highlight();
        }
        // The next entry slides into the selected row; stay in range.
        self.select(self.selected);
        self.status = Some(trash_summary(&moved, &failures, freed, job.method));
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
            self.selection_chosen = false;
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

/// Deletes a file, a link or a whole folder for good. Links are removed,
/// never followed.
fn delete_permanently(path: &Path) -> Result<(), String> {
    let result = match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => std::fs::remove_dir_all(path),
        Ok(_) => std::fs::remove_file(path),
        Err(e) => Err(e),
    };
    result.map_err(|e| {
        if path.exists() && path.is_dir() {
            // Part of the folder may be gone already; its sizes are stale.
            tr!("{} (part of it may be deleted: rescan with r)", e)
        } else {
            e.to_string()
        }
    })
}

/// How a move to the trash or a deletion went, for the footer.
fn trash_summary(
    moved: &[&Path],
    failures: &[(&Path, String)],
    freed: u64,
    method: DeleteMethod,
) -> Status {
    let size = human_size(freed);
    let trash = method == DeleteMethod::Trash;
    let done = match moved {
        [] => None,
        [one] if trash => Some(tr!("Moved {} to the trash ({})", file_name(one), size)),
        [one] => Some(tr!("Deleted {} ({})", file_name(one), size)),
        many if trash => Some(tr!("Moved {} items to the trash ({})", many.len(), size)),
        many => Some(tr!("Deleted {} items ({})", many.len(), size)),
    };
    match (done, failures) {
        (Some(done), []) => Status::Info(done),
        (None, [(path, e)]) if trash => Status::Error(tr!(
            "Could not move {} to the trash: {}",
            file_name(path),
            e
        )),
        (None, [(path, e)]) => Status::Error(tr!("Could not delete {}: {}", file_name(path), e)),
        (done, [(path, e), rest @ ..]) => {
            let failed = if rest.is_empty() {
                tr!("1 failed").to_owned()
            } else {
                tr!("{} failed, first", rest.len() + 1)
            };
            let prefix = done.map_or_else(String::new, |d| format!("{d}; "));
            Status::Error(format!("{prefix}{failed}: {}: {e}", file_name(path)))
        }
        (None, []) => Status::Info(match method {
            DeleteMethod::Trash => tr!("Nothing was moved").to_owned(),
            DeleteMethod::Permanent => tr!("Nothing was deleted").to_owned(),
        }),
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
        trash::Error::TargetedRoot => tr!("a filesystem root cannot be moved to the trash").into(),
        trash::Error::CouldNotAccess { target } => tr!("cannot access {}", target),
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

    use crate::extensions::tally;
    use crate::scan::{Entry, EntryKind};
    use crate::tree::test_support::{build, dir, file};
    use ratatui::buffer::Buffer;
    use std::time::Duration;

    fn browser() -> Browser {
        let tree = build(
            dir(
                "/data",
                vec![
                    dir(
                        "photos",
                        vec![file("a.jpg", 5000, 5000), file("b.jpg", 7000, 7000)],
                    ),
                    dir("music", vec![]),
                    file("small", 10, 10),
                ],
            ),
            SizeMode::Disk,
        );
        let done = ScanState::Done {
            time: Duration::ZERO,
            errors: 0,
            entries: 0,
        };
        let mut browser = Browser::new(tree, done, SizeMode::Disk);
        let ids: Vec<NodeId> = browser.tree.descendants(browser.tree.root()).collect();
        for id in ids {
            let entries: Vec<Entry> = browser
                .tree
                .children(id)
                .iter()
                .map(|&c| {
                    let node = browser.tree.node(c);
                    Entry {
                        name: node.name.to_os_string(),
                        kind: node.kind,
                        apparent: node.apparent,
                        disk: node.disk,
                    }
                })
                .collect();
            browser.extensions.merge(tally(&entries));
        }
        browser.extensions.sort(SizeMode::Disk);
        browser
    }

    fn file_entry(name: &str, size: u64) -> Entry {
        Entry {
            name: name.into(),
            kind: EntryKind::File,
            apparent: size,
            disk: size,
        }
    }

    fn child(browser: &Browser, parent: NodeId, name: &str) -> NodeId {
        *browser
            .tree
            .children(parent)
            .iter()
            .find(|&&id| *browser.tree.node(id).name == *std::ffi::OsStr::new(name))
            .unwrap()
    }

    /// Adds files to `parent` as the scan would.
    fn grow(browser: &mut Browser, parent: NodeId, files: Vec<Entry>) {
        browser.extensions.merge(tally(&files));
        browser.tree.add_children(parent, files).for_each(drop);
        browser.show_growth();
    }

    fn paint_treemap(browser: &mut Browser) {
        let area = Rect::new(0, 0, 20, 5);
        crate::ui::treemap_view::render(&mut Buffer::empty(area), area, browser);
    }

    #[test]
    fn growth_keeps_folder_selection_and_marks() {
        let mut browser = browser();
        let root = browser.tree.root();
        let (photos, music, small) = (
            child(&browser, root, "photos"),
            child(&browser, root, "music"),
            child(&browser, root, "small"),
        );
        browser.select(browser.position_of(small));
        browser.toggle_mark(photos);
        assert_eq!(browser.entries(), [photos, small, music]);

        grow(&mut browser, music, vec![file_entry("song.jpg", 20_000)]);

        assert_eq!(browser.current, root);
        assert_eq!(browser.entries(), [music, photos, small]);
        assert_eq!(
            browser.selected_id(),
            Some(small),
            "the selection follows the entry"
        );
        assert!(browser.marked.contains(&photos));
        assert_eq!(browser.tree.node(root).disk, 32_010);
    }

    #[test]
    fn without_a_choice_the_largest_entry_stays_selected() {
        let mut browser = browser();
        let root = browser.tree.root();
        let (photos, music) = (
            child(&browser, root, "photos"),
            child(&browser, root, "music"),
        );
        assert_eq!(browser.selected_id(), Some(photos));
        grow(&mut browser, music, vec![file_entry("song.jpg", 20_000)]);
        assert_eq!(browser.selected_id(), Some(music));
    }

    #[test]
    fn the_treemap_is_repainted_when_what_it_shows_grew() {
        let mut browser = browser();
        let root = browser.tree.root();
        let (photos, music) = (
            child(&browser, root, "photos"),
            child(&browser, root, "music"),
        );
        browser.current = photos;
        paint_treemap(&mut browser);
        assert!(browser.treemap.is_some());

        // Elsewhere, and the extensions keep their colours.
        grow(&mut browser, music, vec![file_entry("c.jpg", 100)]);
        assert!(browser.treemap.is_some());

        // A new extension takes the first colour.
        grow(&mut browser, music, vec![file_entry("film.mkv", 1_000_000)]);
        assert!(browser.treemap.is_none());

        paint_treemap(&mut browser);
        grow(&mut browser, photos, vec![file_entry("d.jpg", 1)]);
        assert!(browser.treemap.is_none(), "the folder shown grew");
    }

    fn key(browser: &mut Browser, code: KeyCode) {
        browser.handle_key(KeyEvent::new(code, KeyModifiers::NONE));
    }

    fn click(browser: &mut Browser, column: u16, row: u16) {
        browser.handle_mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column,
            row,
            modifiers: KeyModifiers::NONE,
        });
    }

    #[test]
    fn the_extensions_table_takes_the_keys_and_highlights_its_row() {
        let mut browser = browser();
        browser.extensions.merge(tally(&[file_entry("x.iso", 1)]));
        browser.extensions.sort(SizeMode::Disk);
        let labels: Vec<&str> = browser
            .extensions
            .stats()
            .iter()
            .map(|s| s.label())
            .collect();
        assert_eq!(labels, ["jpg", "(none)", "iso"]);
        let selected = browser.selected;

        key(&mut browser, KeyCode::Char('e'));
        assert!(browser.extensions_focused);
        assert_eq!(browser.highlight.as_deref(), Some("jpg"), "the first row");
        key(&mut browser, KeyCode::Down);
        assert_eq!(browser.highlight.as_deref(), Some(""));
        key(&mut browser, KeyCode::End);
        assert_eq!(browser.highlight.as_deref(), Some("iso"));
        key(&mut browser, KeyCode::Down);
        assert_eq!(browser.highlight.as_deref(), Some("iso"), "stays in range");
        key(&mut browser, KeyCode::Char('k'));
        assert_eq!(browser.highlight_rank(), Some(1));
        assert_eq!(browser.selected, selected, "the folder list did not move");

        key(&mut browser, KeyCode::Enter);
        assert!(!browser.extensions_focused);
        assert_eq!(browser.highlight.as_deref(), Some(""), "kept");
        key(&mut browser, KeyCode::Down);
        assert_eq!(
            browser.selected,
            selected + 1,
            "the list has the keys again"
        );

        key(&mut browser, KeyCode::Char('e'));
        assert_eq!(browser.highlight.as_deref(), Some(""), "entering keeps it");
        assert!(browser.clear_highlight());
        assert!(!browser.extensions_focused);
        assert_eq!(browser.highlight, None);
        assert!(!browser.clear_highlight(), "nothing left to clear");
    }

    #[test]
    fn x_highlights_the_selected_files_extension() {
        let mut browser = browser();
        let root = browser.tree.root();
        let photos = child(&browser, root, "photos");
        key(&mut browser, KeyCode::Char('x'));
        assert_eq!(browser.highlight, None, "a folder has no extension");
        assert!(matches!(browser.status, Some(Status::Error(_))));

        browser.current = photos;
        browser.select(0);
        key(&mut browser, KeyCode::Char('x'));
        assert_eq!(browser.highlight.as_deref(), Some("jpg"));
        assert!(!browser.extensions_focused, "the list keeps the keys");
        key(&mut browser, KeyCode::Char('x'));
        assert_eq!(browser.highlight, None, "pressed again, it stops");
    }

    #[test]
    fn clicks_on_the_extensions_table() {
        let mut browser = browser();
        browser.hitboxes.extensions = Rect::new(50, 3, 30, 5);
        browser.hitboxes.rows = Rect::new(0, 3, 40, 5);
        click(&mut browser, 55, 4);
        assert_eq!(browser.highlight.as_deref(), Some(""));
        assert!(browser.extensions_focused);
        click(&mut browser, 55, 3);
        assert_eq!(browser.highlight.as_deref(), Some("jpg"));
        click(&mut browser, 55, 7);
        assert_eq!(browser.highlight.as_deref(), Some("jpg"), "below the rows");

        click(&mut browser, 5, 4);
        assert!(
            !browser.extensions_focused,
            "a click in the list takes the keys"
        );
        assert_eq!(browser.highlight.as_deref(), Some("jpg"));
        assert_eq!(browser.selected, 1);

        click(&mut browser, 55, 3);
        assert_eq!(
            browser.highlight, None,
            "a click on the highlighted row clears it"
        );
    }

    #[test]
    fn the_highlight_follows_its_extension_as_the_table_is_re_ranked() {
        let mut browser = browser();
        let root = browser.tree.root();
        let music = child(&browser, root, "music");
        browser.highlight = Some("jpg".into());
        browser.extensions_focused = true;
        paint_treemap(&mut browser);
        assert_eq!(browser.highlight_rank(), Some(0));

        grow(&mut browser, music, vec![file_entry("film.mkv", 1_000_000)]);
        assert_eq!(browser.highlight.as_deref(), Some("jpg"));
        assert_eq!(browser.highlight_rank(), Some(1));
        assert!(browser.treemap.is_none(), "colours changed");
        key(&mut browser, KeyCode::Up);
        assert_eq!(browser.highlight.as_deref(), Some("mkv"));

        browser.toggle_mode();
        assert_eq!(
            browser.highlight.as_deref(),
            Some("mkv"),
            "kept across size modes"
        );
    }

    #[test]
    fn the_highlighted_total_covers_the_current_folder() {
        let mut browser = browser();
        let root = browser.tree.root();
        let (photos, music) = (
            child(&browser, root, "photos"),
            child(&browser, root, "music"),
        );
        assert_eq!(browser.highlight_total(), None);
        browser.highlight = Some("jpg".into());
        let total = browser.highlight_total().unwrap();
        assert_eq!((total.files, total.disk), (2, 12_000));

        browser.current = music;
        assert_eq!(browser.highlight_total().unwrap().files, 0);
        grow(&mut browser, music, vec![file_entry("song.jpg", 20)]);
        let total = browser.highlight_total().unwrap();
        assert_eq!(
            (total.files, total.disk),
            (1, 20),
            "counted again once it grew"
        );

        browser.current = photos;
        assert_eq!(browser.highlight_total().unwrap().files, 2);
        browser.highlight = Some(String::new());
        assert_eq!(browser.highlight_total().unwrap().files, 0);
        browser.current = root;
        assert_eq!(browser.highlight_total().unwrap().disk, 10);
    }

    #[test]
    fn a_highlight_whose_files_are_all_gone_is_dropped() {
        let mut browser = browser();
        let root = browser.tree.root();
        let photos = child(&browser, root, "photos");
        browser.highlight = Some("jpg".into());
        browser.extensions_focused = true;
        // What a move of `photos` to the trash does to the tree.
        browser
            .extensions
            .remove_subtree(&browser.tree, photos, SizeMode::Disk);
        browser.tree.detach(photos, SizeMode::Disk);
        browser.drop_vanished_highlight();
        assert_eq!(browser.highlight, None);
        assert!(!browser.extensions_focused);

        browser.highlight = Some(String::new());
        browser.drop_vanished_highlight();
        assert_eq!(browser.highlight.as_deref(), Some(""), "still has files");
    }

    #[test]
    fn the_trash_waits_for_the_scan() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("file"), b"data").unwrap();
        let mut browser =
            Browser::start(dir.path(), ScanOptions::default(), SizeMode::Disk, Some(1)).unwrap();
        assert!(browser.is_scanning());
        browser.handle_key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE));
        assert!(browser.overlay.is_none());
        assert!(matches!(&browser.status, Some(Status::Error(text)) if text.contains("scan")));
        assert!(dir.path().join("file").exists());
    }

    #[test]
    fn trash_summaries() {
        let a = Path::new("/data/a.iso");
        let b = Path::new("/data/photos");
        assert_eq!(
            text(trash_summary(&[a], &[], 2048, DeleteMethod::Trash)),
            "info: Moved a.iso to the trash (2.0 KiB)"
        );
        assert_eq!(
            text(trash_summary(&[a, b], &[], 2048, DeleteMethod::Trash)),
            "info: Moved 2 items to the trash (2.0 KiB)"
        );
        assert_eq!(
            text(trash_summary(
                &[],
                &[(a, "no such file".into())],
                0,
                DeleteMethod::Trash
            )),
            "error: Could not move a.iso to the trash: no such file"
        );
        assert_eq!(
            text(trash_summary(
                &[a],
                &[(b, "denied".into())],
                1024,
                DeleteMethod::Trash
            )),
            "error: Moved a.iso to the trash (1.0 KiB); 1 failed: photos: denied"
        );
        assert_eq!(
            text(trash_summary(
                &[],
                &[(a, "x".into()), (b, "y".into())],
                0,
                DeleteMethod::Trash
            )),
            "error: 2 failed, first: a.iso: x"
        );
    }

    #[test]
    fn deletion_summaries() {
        let a = Path::new("/data/a.iso");
        let b = Path::new("/data/photos");
        let method = DeleteMethod::Permanent;
        assert_eq!(
            text(trash_summary(&[a, b], &[], 2048, method)),
            "info: Deleted 2 items (2.0 KiB)"
        );
        assert_eq!(
            text(trash_summary(&[], &[(a, "denied".into())], 0, method)),
            "error: Could not delete a.iso: denied"
        );
        assert_eq!(
            text(trash_summary(&[], &[], 0, method)),
            "info: Nothing was deleted"
        );
    }

    #[test]
    fn permanent_deletion_removes_files_and_folders() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("file"), b"data").unwrap();
        std::fs::create_dir_all(dir.path().join("folder/inner")).unwrap();
        std::fs::write(dir.path().join("folder/inner/x"), b"x").unwrap();
        std::fs::write(dir.path().join("keep"), b"keep").unwrap();
        let mut browser =
            Browser::start(dir.path(), ScanOptions::default(), SizeMode::Disk, Some(1)).unwrap();
        while browser.is_scanning() {
            browser.check_scan().unwrap();
            std::thread::sleep(Duration::from_millis(5));
        }
        browser.delete = DeleteMethod::Permanent;
        let root = browser.tree.root();
        browser.marked.insert(child(&browser, root, "file"));
        browser.marked.insert(child(&browser, root, "folder"));
        browser.handle_key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE));
        browser.handle_overlay_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        while browser.overlay.is_some() {
            browser.check_trash();
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(!dir.path().join("file").exists());
        assert!(!dir.path().join("folder").exists());
        assert!(dir.path().join("keep").exists());
        assert_eq!(browser.entries().len(), 1);
        assert!(
            matches!(&browser.status, Some(Status::Info(text)) if text.starts_with("Deleted 2 items")),
            "{:?}",
            browser.status.as_ref().map(|s| match s {
                Status::Info(t) | Status::Error(t) => t.clone(),
            })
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
