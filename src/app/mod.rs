//! Application state and the event loop.

mod cleanup;
mod dialog;
mod disk;
mod docker;
mod help;
mod keys;
mod list;
mod mouse;
mod scanning;
mod settings;

pub use cleanup::{CleanupDialog, CleanupJob};
pub use dialog::{Answer, Question};
pub use disk::{Browser, Overlay, TrashItem};
pub use docker::{DockerOverlay, DockerTab, DockerView, MarkedBatch, Removable};
pub use help::{HelpDialog, HelpSection};
pub use list::ListCursor;
pub use scanning::{ScanJob, ScanState};
pub use settings::{SettingRow, SettingsDialog};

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
use crate::i18n::{self, tr};
use crate::scan::ScanOptions;
use crate::settings::Settings;
use crate::tree::SizeMode;
use crate::ui;

use keys::FunctionAction;
use settings::SettingsOutcome;

pub struct App {
    pub tab: Tab,
    /// The disk tab, browsable while its scan runs.
    pub disk: Box<Browser>,
    /// The Docker tab, present only when the `docker` CLI is installed.
    pub docker: Option<DockerTab>,
    /// Where each tab's name was last drawn; kept up to date by the renderer.
    pub tab_hitboxes: Vec<(Rect, Tab)>,
    /// The settings in effect, as last saved.
    pub settings: Settings,
    /// The file the settings are saved to; None when there is no
    /// configuration folder.
    pub settings_path: Option<PathBuf>,
    /// The settings dialog, over either tab; it takes all the input.
    pub settings_dialog: Option<SettingsDialog>,
    /// The help, over either tab; it takes all the input.
    pub help: Option<HelpDialog>,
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
    /// Starts scanning `root` in the background, measuring sizes by
    /// `mode` (from the command line or the settings).
    pub fn start(
        root: PathBuf,
        opts: ScanOptions,
        mode: SizeMode,
        threads: Option<usize>,
        settings: Settings,
        settings_path: Option<PathBuf>,
    ) -> Result<Self> {
        let mut disk = Browser::start(&root, opts, mode, threads)?;
        disk.delete = settings.delete;
        Ok(App {
            tab: Tab::Disk,
            disk: Box::new(disk),
            docker: docker_cli::is_installed().then(DockerTab::default),
            tab_hitboxes: Vec::new(),
            settings,
            settings_path,
            settings_dialog: None,
            help: None,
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

    /// Whether a dialog is shown, which then takes all the input.
    fn dialog_open(&self) -> bool {
        if self.settings_dialog.is_some() || self.help.is_some() {
            return true;
        }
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
        if let Some(dialog) = &mut self.settings_dialog {
            let outcome = dialog.handle_key(key);
            self.close_settings(outcome);
            return;
        }
        if let Some(help) = &mut self.help {
            if !help.handle_key(key) {
                self.help = None;
            }
            return;
        }
        if self.dialog_open() {
            match (self.tab, &mut self.docker) {
                (Tab::Disk, _) => self.disk.handle_overlay_key(key),
                (Tab::Docker, Some(docker)) => docker.handle_overlay_key(key),
                (Tab::Docker, None) => {}
            }
            return;
        }
        // Function keys are shortcuts for the tabs' own keys.
        let key = match keys::function_action(key) {
            Some(FunctionAction::Help) => return self.open_help(),
            Some(FunctionAction::Settings) => return self.open_settings(),
            Some(FunctionAction::Quit) => {
                self.should_quit = true;
                return;
            }
            Some(FunctionAction::Same(code)) => KeyEvent::new(code, KeyModifiers::NONE),
            None => key,
        };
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
            KeyCode::Char('s') => self.open_settings(),
            KeyCode::Char('?') => self.open_help(),
            _ => match (self.tab, &mut self.docker) {
                (Tab::Disk, _) => self.disk.handle_key(key),
                (Tab::Docker, Some(docker)) => docker.handle_key(key),
                (Tab::Docker, None) => {}
            },
        }
    }

    /// Opens the help, with the active tab's keys first.
    fn open_help(&mut self) {
        self.set_status(None);
        self.help = Some(HelpDialog::new(self.tab, self.docker.is_some()));
    }

    /// Opens the settings dialog with the settings in effect; the size
    /// mode is the one shown now, which `a` may have changed.
    fn open_settings(&mut self) {
        self.set_status(None);
        let current = Settings {
            size_mode: self.disk.mode,
            ..self.settings
        };
        self.settings_dialog = Some(SettingsDialog::new(current));
    }

    /// Closes the settings dialog once saved or cancelled. Saved settings
    /// take effect at once, even if the file cannot be written.
    fn close_settings(&mut self, outcome: SettingsOutcome) {
        let settings = match outcome {
            SettingsOutcome::Stay => return,
            SettingsOutcome::Cancel => {
                self.settings_dialog = None;
                return;
            }
            SettingsOutcome::Save(settings) => settings,
        };
        self.settings_dialog = None;
        self.settings = settings;
        if self.disk.mode != settings.size_mode {
            self.disk.toggle_mode();
        }
        self.disk.delete = settings.delete;
        i18n::set_language(settings.language.resolve());
        let status = match &self.settings_path {
            Some(path) => match settings.save(path) {
                Ok(()) => Status::Info(tr!("Settings saved to {}", path.display())),
                Err(e) => Status::Error(tr!(
                    "Settings applied but not saved to {}: {}",
                    path.display(),
                    e
                )),
            },
            None => Status::Error(
                tr!("Settings applied but not saved: no configuration folder found").to_owned(),
            ),
        };
        self.set_status(Some(status));
    }

    /// Shows `status` in the active tab's footer.
    fn set_status(&mut self, status: Option<Status>) {
        match (self.tab, &mut self.docker) {
            (Tab::Docker, Some(docker)) => docker.status = status,
            _ => self.disk.status = status,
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
        if let Some(dialog) = &mut self.settings_dialog {
            let outcome = dialog.handle_mouse(mouse);
            self.close_settings(outcome);
            return;
        }
        if let Some(help) = &mut self.help {
            if !help.handle_mouse(mouse) {
                self.help = None;
            }
            return;
        }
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

    fn press(app: &mut App, code: KeyCode) {
        app.handle_key(KeyEvent::new(code, KeyModifiers::NONE));
    }

    #[test]
    fn saved_settings_apply_at_once_and_go_to_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config").join("config.toml");
        let disk = Browser::start(dir.path(), ScanOptions::default(), SizeMode::Disk, Some(1));
        let mut app = App {
            tab: Tab::Disk,
            disk: Box::new(disk.unwrap()),
            docker: None,
            tab_hitboxes: Vec::new(),
            settings: Settings::default(),
            settings_path: Some(path.clone()),
            settings_dialog: None,
            help: None,
            should_quit: false,
        };

        press(&mut app, KeyCode::Char('s'));
        assert!(app.settings_dialog.is_some());
        press(&mut app, KeyCode::Char('q'));
        assert!(app.settings_dialog.is_none(), "q cancels the dialog");
        assert!(!app.should_quit, "and does not quit");
        assert!(!path.exists());

        press(&mut app, KeyCode::Char('s'));
        press(&mut app, KeyCode::Right);
        press(&mut app, KeyCode::Down);
        press(&mut app, KeyCode::Char(' '));
        press(&mut app, KeyCode::Enter);
        assert!(app.settings_dialog.is_none());
        assert_eq!(app.disk.mode, SizeMode::Apparent);
        assert_eq!(app.disk.delete, crate::settings::DeleteMethod::Permanent);
        assert_eq!(Settings::load(&path).unwrap(), app.settings);
        assert!(matches!(&app.disk.status, Some(Status::Info(text)) if text.contains("saved")));

        // The dialog opens with the size mode shown, which `a` changes.
        press(&mut app, KeyCode::Char('a'));
        press(&mut app, KeyCode::Char('s'));
        let dialog = app.settings_dialog.as_ref().unwrap();
        assert_eq!(dialog.draft.size_mode, SizeMode::Disk);
    }

    #[test]
    fn function_keys_act_as_their_keys() {
        let dir = tempfile::tempdir().unwrap();
        let disk = Browser::start(dir.path(), ScanOptions::default(), SizeMode::Disk, Some(1));
        let mut app = App {
            tab: Tab::Disk,
            disk: Box::new(disk.unwrap()),
            docker: None,
            tab_hitboxes: Vec::new(),
            settings: Settings::default(),
            settings_path: None,
            settings_dialog: None,
            help: None,
            should_quit: false,
        };
        press(&mut app, KeyCode::Insert);
        assert!(
            app.disk.marked.is_empty(),
            "nothing to mark in an empty folder"
        );
        press(&mut app, KeyCode::F(9));
        assert!(app.settings_dialog.is_some());
        press(&mut app, KeyCode::F(10));
        assert!(!app.should_quit, "the dialog takes the function keys too");
        press(&mut app, KeyCode::Esc);
        press(&mut app, KeyCode::F(12));
        assert!(!app.should_quit);
        press(&mut app, KeyCode::F(1));
        assert!(app.help.is_some());
        press(&mut app, KeyCode::Down);
        assert!(app.help.is_some(), "the help scrolls");
        press(&mut app, KeyCode::F(10));
        assert!(app.help.is_none(), "any other key closes the help");
        assert!(!app.should_quit);
        press(&mut app, KeyCode::Char('?'));
        press(&mut app, KeyCode::Esc);
        assert!(app.help.is_none());
        assert!(!app.should_quit, "Esc only closes the help");
        press(&mut app, KeyCode::F(10));
        assert!(app.should_quit);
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
            settings: Settings::default(),
            settings_path: None,
            settings_dialog: None,
            help: None,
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
