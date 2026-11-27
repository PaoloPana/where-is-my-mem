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
            terminal.draw(|frame| ui::render(frame, &mut self))?;
            match self.phase {
                // Wake up regularly to refresh the progress counters.
                Phase::Scanning(_) => {
                    if event::poll(Duration::from_millis(100))? {
                        self.handle_event(event::read()?);
                    }
                }
                // Nothing changes on its own: block until the next input.
                Phase::Browsing(_) => self.handle_event(event::read()?),
            }
        }
        Ok(())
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
        if ctrl_c || matches!(key.code, KeyCode::Char('q') | KeyCode::Esc) {
            self.should_quit = true;
            return;
        }
        if let Phase::Browsing(browser) = &mut self.phase {
            browser.handle_key(key);
        }
    }
}

impl Browser {
    fn handle_key(&mut self, key: KeyEvent) {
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
            _ => {}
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
}
