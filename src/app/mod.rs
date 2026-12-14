//! Application state and the event loop.

mod cleanup;
mod dialog;
mod disk;
mod docker;
mod list;
mod mouse;

pub use cleanup::{CleanupDialog, CleanupJob};
pub use dialog::{Answer, Question};
pub use disk::{Browser, Overlay, TrashItem};
pub use docker::{DockerOverlay, DockerTab, DockerView, MarkedBatch, Removable};
pub use list::ListCursor;

use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow};
use ratatui::DefaultTerminal;
use ratatui::crossterm::event::{
    self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent,
    MouseEventKind,
};
use ratatui::layout::{Position, Rect};

use crate::docker as docker_cli;
use crate::extensions::ExtensionTable;
use crate::scan::{self, Progress, ScanOptions};
use crate::tree::{SizeMode, Tree};
use crate::ui;

/// Stack size for scanner threads: recursion depth follows directory depth.
const SCAN_STACK_SIZE: usize = 64 * 1024 * 1024;

pub struct App {
    pub tab: Tab,
    /// The disk tab: scanning, then browsing.
    pub phase: Phase,
    /// The Docker tab, present only when the `docker` CLI is installed.
    pub docker: Option<DockerTab>,
    /// Where each tab's name was last drawn; kept up to date by the renderer.
    pub tab_hitboxes: Vec<(Rect, Tab)>,
    should_quit: bool,
}

/// Outcome of the last action, shown in a tab's footer until the next key.
pub enum Status {
    Info(String),
    Error(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Disk,
    Docker,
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
            tab: Tab::Disk,
            docker: docker_cli::is_installed().then(DockerTab::default),
            tab_hitboxes: Vec::new(),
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
            if let Some(docker) = &mut self.docker {
                docker.check();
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
        let disk_busy = match &self.phase {
            Phase::Scanning(_) => true,
            Phase::Browsing(browser) => matches!(browser.overlay, Some(Overlay::Trashing(_))),
        };
        disk_busy || self.docker.as_ref().is_some_and(DockerTab::is_busy)
    }

    fn switch_to(&mut self, tab: Tab) {
        match (tab, &mut self.docker) {
            (Tab::Disk, _) => self.tab = Tab::Disk,
            (Tab::Docker, Some(docker)) => {
                self.tab = Tab::Docker;
                docker.on_enter();
            }
            (Tab::Docker, None) => {}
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
        let browser = Browser::new(
            outcome.tree,
            outcome.extensions,
            job.mode,
            job.started.elapsed(),
            job.progress.errors.load(Ordering::Relaxed),
        );
        self.phase = Phase::Browsing(Box::new(browser));
        Ok(())
    }

    fn handle_event(&mut self, event: Event) {
        match event {
            Event::Key(key) if key.kind == KeyEventKind::Press => self.handle_key(key),
            Event::Mouse(mouse) => self.handle_mouse(mouse),
            // Resizes simply trigger a redraw on the next loop iteration.
            _ => {}
        }
    }

    /// Whether the active tab shows a dialog, which then takes all the input.
    fn dialog_open(&self) -> bool {
        match self.tab {
            Tab::Disk => {
                matches!(&self.phase, Phase::Browsing(browser) if browser.overlay.is_some())
            }
            Tab::Docker => self.docker.as_ref().is_some_and(|d| d.overlay.is_some()),
        }
    }

    fn handle_key(&mut self, key: KeyEvent) {
        let ctrl_c =
            key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL);
        if ctrl_c {
            self.should_quit = true;
            return;
        }
        // An open dialog takes every key, including `q`, Esc and Tab.
        if self.dialog_open() {
            match (self.tab, &mut self.phase, &mut self.docker) {
                (Tab::Disk, Phase::Browsing(browser), _) => browser.handle_overlay_key(key),
                (Tab::Docker, _, Some(docker)) => docker.handle_overlay_key(key),
                _ => {}
            }
            return;
        }
        match key.code {
            // Esc first unmarks what is marked in the tab; with nothing marked it quits.
            KeyCode::Esc if self.clear_marks() => {}
            KeyCode::Char('q') | KeyCode::Esc => self.should_quit = true,
            KeyCode::Tab | KeyCode::BackTab => self.switch_to(match self.tab {
                Tab::Disk => Tab::Docker,
                Tab::Docker => Tab::Disk,
            }),
            KeyCode::Char('1') => self.switch_to(Tab::Disk),
            KeyCode::Char('2') => self.switch_to(Tab::Docker),
            _ => match (self.tab, &mut self.phase, &mut self.docker) {
                (Tab::Disk, Phase::Browsing(browser), _) => browser.handle_key(key),
                (Tab::Docker, _, Some(docker)) => docker.handle_key(key),
                _ => {}
            },
        }
    }

    /// Unmarks everything in the active tab; false if nothing was marked.
    fn clear_marks(&mut self) -> bool {
        match (self.tab, &mut self.phase, &mut self.docker) {
            (Tab::Disk, Phase::Browsing(browser), _) => browser.clear_marks(),
            (Tab::Docker, _, Some(docker)) => docker.clear_marks(),
            _ => false,
        }
    }

    fn handle_mouse(&mut self, mouse: MouseEvent) {
        // An open dialog only answers clicks on its own buttons and options.
        if self.dialog_open() {
            match (self.tab, &mut self.phase, &mut self.docker) {
                (Tab::Disk, Phase::Browsing(browser), _) => browser.handle_overlay_mouse(mouse),
                (Tab::Docker, _, Some(docker)) => docker.handle_overlay_mouse(mouse),
                _ => {}
            }
            return;
        }
        if mouse.kind == MouseEventKind::Down(MouseButton::Left) {
            let pos = Position::new(mouse.column, mouse.row);
            if let Some(&(_, tab)) = self
                .tab_hitboxes
                .iter()
                .find(|(area, _)| area.contains(pos))
            {
                self.switch_to(tab);
                return;
            }
        }
        match (self.tab, &mut self.phase, &mut self.docker) {
            (Tab::Disk, Phase::Browsing(browser), _) => browser.handle_mouse(mouse),
            (Tab::Docker, _, Some(docker)) => docker.handle_mouse(mouse),
            _ => {}
        }
    }
}
