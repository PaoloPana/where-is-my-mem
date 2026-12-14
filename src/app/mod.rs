//! Application state and the event loop.

mod cleanup;
mod dialog;
mod disk;
mod docker;
mod list;
mod mouse;
mod scanning;

pub use cleanup::{CleanupDialog, CleanupJob};
pub use dialog::{Answer, Question};
pub use disk::{Browser, Overlay, TrashItem};
pub use docker::{DockerOverlay, DockerTab, DockerView, MarkedBatch, Removable};
pub use list::ListCursor;
pub use scanning::{ScanJob, ScanState};

use std::path::PathBuf;
use std::time::Duration;

use anyhow::Result;
use ratatui::DefaultTerminal;
use ratatui::crossterm::event::{
    self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent,
    MouseEventKind,
};
use ratatui::layout::{Position, Rect};

use crate::docker as docker_cli;
use crate::scan::ScanOptions;
use crate::tree::SizeMode;
use crate::ui;

pub struct App {
    pub tab: Tab,
    /// The disk tab, browsable while its scan runs.
    pub disk: Box<Browser>,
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

impl App {
    /// Starts scanning `root` in the background.
    pub fn start(
        root: PathBuf,
        opts: ScanOptions,
        mode: SizeMode,
        threads: Option<usize>,
    ) -> Result<Self> {
        Ok(App {
            tab: Tab::Disk,
            disk: Box::new(Browser::start(&root, opts, mode, threads)?),
            docker: docker_cli::is_installed().then(DockerTab::default),
            tab_hitboxes: Vec::new(),
            should_quit: false,
        })
    }

    pub fn run(mut self, terminal: &mut DefaultTerminal) -> Result<()> {
        while !self.should_quit {
            self.disk.check_scan()?;
            self.disk.check_trash();
            if let Some(docker) = &mut self.docker {
                docker.check();
            }
            terminal.draw(|frame| ui::render(frame, &mut self))?;
            if self.is_busy() {
                // Wake up regularly to refresh progress and pick up results,
                // at once if the scan sent more than could be added.
                let wait = if self.disk.scan_is_behind() {
                    Duration::ZERO
                } else {
                    Duration::from_millis(100)
                };
                if event::poll(wait)? {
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
        let disk_busy = self.disk.is_scanning()
            || self.disk.is_rescanning()
            || matches!(self.disk.overlay, Some(Overlay::Trashing(_)));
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
            Tab::Disk => self.disk.overlay.is_some(),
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
            match (self.tab, &mut self.docker) {
                (Tab::Disk, _) => self.disk.handle_overlay_key(key),
                (Tab::Docker, Some(docker)) => docker.handle_overlay_key(key),
                (Tab::Docker, None) => {}
            }
            return;
        }
        match key.code {
            // Esc first stops highlighting an extension, then unmarks what is
            // marked in the tab; with neither, it quits.
            KeyCode::Esc if self.tab == Tab::Disk && self.disk.clear_highlight() => {}
            KeyCode::Esc if self.clear_marks() => {}
            KeyCode::Char('q') | KeyCode::Esc => self.should_quit = true,
            KeyCode::Tab | KeyCode::BackTab => self.switch_to(match self.tab {
                Tab::Disk => Tab::Docker,
                Tab::Docker => Tab::Disk,
            }),
            KeyCode::Char('1') => self.switch_to(Tab::Disk),
            KeyCode::Char('2') => self.switch_to(Tab::Docker),
            _ => match (self.tab, &mut self.docker) {
                (Tab::Disk, _) => self.disk.handle_key(key),
                (Tab::Docker, Some(docker)) => docker.handle_key(key),
                (Tab::Docker, None) => {}
            },
        }
    }

    /// Unmarks everything in the active tab; false if nothing was marked.
    fn clear_marks(&mut self) -> bool {
        match (self.tab, &mut self.docker) {
            (Tab::Disk, _) => self.disk.clear_marks(),
            (Tab::Docker, Some(docker)) => docker.clear_marks(),
            (Tab::Docker, None) => false,
        }
    }

    fn handle_mouse(&mut self, mouse: MouseEvent) {
        // An open dialog only answers clicks on its own buttons and options.
        if self.dialog_open() {
            match (self.tab, &mut self.docker) {
                (Tab::Disk, _) => self.disk.handle_overlay_mouse(mouse),
                (Tab::Docker, Some(docker)) => docker.handle_overlay_mouse(mouse),
                (Tab::Docker, None) => {}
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
        match (self.tab, &mut self.docker) {
            (Tab::Disk, _) => self.disk.handle_mouse(mouse),
            (Tab::Docker, Some(docker)) => docker.handle_mouse(mouse),
            (Tab::Docker, None) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn esc(app: &mut App) {
        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    }

    #[test]
    fn esc_clears_the_highlight_then_the_marks_then_quits() {
        let dir = tempfile::tempdir().unwrap();
        let disk = Browser::start(dir.path(), ScanOptions::default(), SizeMode::Disk, Some(1));
        let mut app = App {
            tab: Tab::Disk,
            disk: Box::new(disk.unwrap()),
            docker: None,
            tab_hitboxes: Vec::new(),
            should_quit: false,
        };
        let root = app.disk.tree.root();
        app.disk.marked.insert(root);
        app.disk.highlight = Some("txt".into());

        esc(&mut app);
        assert_eq!(app.disk.highlight, None);
        assert!(!app.disk.marked.is_empty());
        esc(&mut app);
        assert!(app.disk.marked.is_empty());
        assert!(!app.should_quit);
        esc(&mut app);
        assert!(app.should_quit);
    }
}
