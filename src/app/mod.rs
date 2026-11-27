//! Application state and the event loop.

mod disk;
mod docker;

pub use disk::{Browser, Overlay, Status};
pub use docker::DockerTab;

use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow};
use ratatui::DefaultTerminal;
use ratatui::crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};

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
    should_quit: bool,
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
        disk_busy || self.docker.as_ref().is_some_and(DockerTab::is_loading)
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
        // An open dialog takes every key, including `q`, Esc and Tab.
        if let (Tab::Disk, Phase::Browsing(browser)) = (self.tab, &mut self.phase)
            && browser.overlay.is_some()
        {
            browser.handle_overlay_key(key);
            return;
        }
        match key.code {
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
}
