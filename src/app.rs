//! Application state and the event loop.

use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow};
use ratatui::DefaultTerminal;
use ratatui::crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

use crate::extensions::ExtensionTable;
use crate::format::human_size;
use crate::scan::{self, Progress, ScanOptions};
use crate::tree::{NodeId, SizeMode, Tree};
use crate::ui;
use crate::ui::treemap_view::TreemapCache;

/// Stack size for scanner threads: recursion depth follows directory depth.
const SCAN_STACK_SIZE: usize = 64 * 1024 * 1024;

pub struct App {
    pub phase: Phase,
    should_quit: bool,
}

pub enum Phase {
    Scanning(ScanJob),
    Browsing(Box<Browser>),
}

/// A scan running on a background thread.
pub struct ScanJob {
    pub root: PathBuf,
    pub progress: Arc<Progress>,
    pub started: Instant,
    /// Size mode the tree is sorted by when the scan completes.
    mode: SizeMode,
    rx: Receiver<io::Result<ScanOutcome>>,
}

struct ScanOutcome {
    tree: Tree,
    extensions: ExtensionTable,
}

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

impl App {
    /// Starts scanning `root` in the background.
    pub fn start(
        root: PathBuf,
        opts: ScanOptions,
        mode: SizeMode,
        threads: Option<usize>,
    ) -> Result<Self> {
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(threads.unwrap_or(0))
            .stack_size(SCAN_STACK_SIZE)
            .thread_name(|i| format!("scan-{i}"))
            .build()
            .context("cannot start scanner threads")?;
        let progress = Arc::new(Progress::default());
        let (tx, rx) = mpsc::channel();

        let (scan_root, scan_progress) = (root.clone(), Arc::clone(&progress));
        thread::Builder::new()
            .name("scan".into())
            .stack_size(SCAN_STACK_SIZE)
            .spawn(move || {
                let outcome = pool.install(|| {
                    scan::scan(&scan_root, &opts, &scan_progress).map(|node| {
                        let tree = Tree::from_scan(node, scan_root.clone(), mode);
                        let extensions = ExtensionTable::build(&tree, mode);
                        ScanOutcome { tree, extensions }
                    })
                });
                // The receiver is gone only if the user quit mid-scan.
                let _ = tx.send(outcome);
            })
            .context("cannot start scan thread")?;

        Ok(App {
            phase: Phase::Scanning(ScanJob {
                root,
                progress,
                started: Instant::now(),
                mode,
                rx,
            }),
            should_quit: false,
        })
    }

    pub fn run(mut self, terminal: &mut DefaultTerminal) -> Result<()> {
        while !self.should_quit {
            self.check_scan()?;
            if let Phase::Browsing(browser) = &mut self.phase {
                browser.check_trash();
            }
            terminal.draw(|frame| ui::render(frame, &mut self))?;
            if self.is_busy() {
                // Wake up regularly to refresh progress and pick up results.
                if event::poll(Duration::from_millis(100))? {
                    self.handle_event(event::read()?);
                }
            } else {
                // Nothing changes on its own: block until the next input.
                self.handle_event(event::read()?);
            }
        }
        Ok(())
    }

    /// Whether background work is running that the screen should follow.
    fn is_busy(&self) -> bool {
        match &self.phase {
            Phase::Scanning(_) => true,
            Phase::Browsing(browser) => matches!(browser.overlay, Some(Overlay::Trashing(_))),
        }
    }

    /// Switches to browsing once the background scan has delivered its result.
    fn check_scan(&mut self) -> Result<()> {
        let Phase::Scanning(job) = &self.phase else {
            return Ok(());
        };
        let outcome = match job.rx.try_recv() {
            Ok(outcome) => {
                outcome.with_context(|| format!("cannot scan {}", job.root.display()))?
            }
            Err(TryRecvError::Empty) => return Ok(()),
            Err(TryRecvError::Disconnected) => return Err(anyhow!("the scan thread crashed")),
        };
        let browser = Browser {
            current: outcome.tree.root(),
            tree: outcome.tree,
            extensions: outcome.extensions,
            mode: job.mode,
            selected: 0,
            list_offset: 0,
            list_height: 1,
            scan_time: job.started.elapsed(),
            scan_errors: job.progress.errors.load(Ordering::Relaxed),
            treemap: None,
            overlay: None,
            status: None,
        };
        self.phase = Phase::Browsing(Box::new(browser));
        Ok(())
    }

    fn handle_event(&mut self, event: Event) {
        let Event::Key(key) = event else {
            // Resizes simply trigger a redraw on the next loop iteration.
            return;
        };
        if key.kind != KeyEventKind::Press {
            return;
        }
        let ctrl_c =
            key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL);
        if ctrl_c {
            self.should_quit = true;
            return;
        }
        match &mut self.phase {
            // An open dialog takes every key, including `q` and Esc.
            Phase::Browsing(browser) if browser.overlay.is_some() => {
                browser.handle_overlay_key(key)
            }
            _ if matches!(key.code, KeyCode::Char('q') | KeyCode::Esc) => self.should_quit = true,
            Phase::Browsing(browser) => browser.handle_key(key),
            Phase::Scanning(_) => {}
        }
    }
}

impl Browser {
    fn handle_key(&mut self, key: KeyEvent) {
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

    fn handle_overlay_key(&mut self, key: KeyEvent) {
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
            let came_from = self.current;
            self.current = parent;
            self.selected = self
                .entries()
                .iter()
                .position(|&id| id == came_from)
                .unwrap_or(0);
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
    fn check_trash(&mut self) {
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
