//! The help dialog: every key and what it does, grouped by where it acts,
//! scrolled when it does not fit.

use ratatui::crossterm::event::{KeyCode, KeyEvent, MouseButton, MouseEvent, MouseEventKind};

use super::Tab;
use super::keys::FUNCTION_KEYS;
use super::mouse::WHEEL_STEP;
use crate::i18n::{tr, tr_key, translate};

/// A group of keys, under a heading.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HelpSection {
    pub title: &'static str,
    /// Each key, or keys, and what it does.
    pub keys: Vec<(String, &'static str)>,
}

fn section(title: &'static str, keys: &[(&'static str, &'static str)]) -> HelpSection {
    HelpSection {
        title,
        keys: keys
            .iter()
            .map(|&(key, action)| (translate(key).to_owned(), translate(action)))
            .collect(),
    }
}

const GLOBAL: &[(&str, &str)] = &[
    (
        "Tab  1  2",
        tr_key!("switch between the Disk and Docker tabs"),
    ),
    ("↑ ↓  k j", tr_key!("move the selection")),
    ("PgUp PgDn", tr_key!("move by one page")),
    ("Home End  g G", tr_key!("first / last entry")),
    (
        "Space  Insert",
        tr_key!("mark or unmark the selected entry, then move down"),
    ),
    (
        "Esc",
        tr_key!("stop highlighting, then unmark; with neither, quit"),
    ),
    ("s", tr_key!("settings")),
    ("? F1", tr_key!("this help")),
    ("q  Ctrl-C", tr_key!("quit")),
];

const DISK: &[(&str, &str)] = &[
    ("Enter → l", tr_key!("open the selected folder")),
    ("Backspace ← h", tr_key!("go to the parent folder")),
    ("a", tr_key!("toggle disk usage / apparent size")),
    (
        "d  Delete",
        tr_key!("trash or delete the marked entries, or the selected"),
    ),
    (
        "r",
        tr_key!("rescan the selected folder, or the current one"),
    ),
    ("R", tr_key!("rescan the current folder")),
    (
        "e",
        tr_key!("move the keys to the extensions table and back"),
    ),
    (
        "x",
        tr_key!("highlight the selected file's extension; again, stop"),
    ),
];

const DOCKER: &[(&str, &str)] = &[
    (
        "← → h l",
        tr_key!("switch view: images, containers, volumes, build cache"),
    ),
    (
        "d  Delete",
        tr_key!("remove the marked entries, or the selected one"),
    ),
    (
        "p",
        tr_key!("in build cache: prune the reclaimable records"),
    ),
    (
        "c",
        tr_key!("clean up unused images, containers and volumes"),
    ),
    ("r", tr_key!("read everything from Docker again")),
];

const DIALOGS: &[(&str, &str)] = &[
    ("Enter", tr_key!("press the highlighted button")),
    ("Tab", tr_key!("highlight the other button")),
    ("y", tr_key!("confirm at once")),
    ("n  Esc  q", tr_key!("cancel")),
    (
        "↑ ↓  Space",
        tr_key!("in the cleanup and settings dialogs: pick, change"),
    ),
];

const MOUSE: &[(&str, &str)] = &[
    (
        tr_key!("click"),
        tr_key!("select; on a tab, path folder or extension, go there"),
    ),
    (tr_key!("double click"), tr_key!("open a folder")),
    (tr_key!("Ctrl + click"), tr_key!("mark or unmark")),
    (tr_key!("right click"), tr_key!("go to the parent folder")),
    (tr_key!("wheel"), tr_key!("move the selection")),
];

/// The help's sections: the keys of every tab, those of the active tab
/// first, and the Docker tab's only when it exists.
pub fn sections(tab: Tab, has_docker: bool) -> Vec<HelpSection> {
    let disk = section(tr!("Disk tab"), DISK);
    let docker = has_docker.then(|| section(tr!("Docker tab"), DOCKER));
    let mut sections = vec![section(tr!("Everywhere"), GLOBAL)];
    match (tab, docker) {
        (Tab::Docker, Some(docker)) => sections.extend([docker, disk]),
        (_, docker) => sections.extend(std::iter::once(disk).chain(docker)),
    }
    sections.push(HelpSection {
        title: tr!("Function keys"),
        keys: FUNCTION_KEYS
            .iter()
            .map(|f| (format!("F{}", f.number), translate(f.label)))
            .collect(),
    });
    sections.push(section(tr!("Dialogs"), DIALOGS));
    sections.push(section(tr!("Mouse"), MOUSE));
    sections
}

/// The help as shown: its sections and how far it is scrolled.
#[derive(Debug)]
pub struct HelpDialog {
    pub sections: Vec<HelpSection>,
    /// First visible line.
    pub scroll: usize,
    /// Lines that do not fit, as of the last render: the most `scroll` can
    /// be. Kept up to date by the renderer.
    pub max_scroll: usize,
    /// Visible lines, as of the last render.
    pub height: usize,
}

impl HelpDialog {
    pub fn new(tab: Tab, has_docker: bool) -> Self {
        HelpDialog {
            sections: sections(tab, has_docker),
            scroll: 0,
            max_scroll: usize::MAX,
            height: 1,
        }
    }

    /// Scrolls with the navigation keys; Esc, Enter, `q`, `?` or F1
    /// close it, and so does any other key but those. Returns whether it
    /// stays open.
    pub fn handle_key(&mut self, key: KeyEvent) -> bool {
        let page = self.height.max(1);
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => self.scroll_to(self.scroll.saturating_sub(1)),
            KeyCode::Down | KeyCode::Char('j') => self.scroll_to(self.scroll.saturating_add(1)),
            KeyCode::PageUp => self.scroll_to(self.scroll.saturating_sub(page)),
            KeyCode::PageDown | KeyCode::Char(' ') => {
                self.scroll_to(self.scroll.saturating_add(page));
            }
            KeyCode::Home | KeyCode::Char('g') => self.scroll_to(0),
            KeyCode::End | KeyCode::Char('G') => self.scroll_to(usize::MAX),
            _ => return false,
        }
        true
    }

    /// The wheel scrolls; a click closes. Returns whether it stays open.
    pub fn handle_mouse(&mut self, mouse: MouseEvent) -> bool {
        match mouse.kind {
            MouseEventKind::ScrollDown => self.scroll_to(self.scroll.saturating_add(WHEEL_STEP)),
            MouseEventKind::ScrollUp => self.scroll_to(self.scroll.saturating_sub(WHEEL_STEP)),
            MouseEventKind::Down(MouseButton::Left | MouseButton::Right) => return false,
            _ => {}
        }
        true
    }

    fn scroll_to(&mut self, line: usize) {
        self.scroll = line.min(self.max_scroll);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::crossterm::event::KeyModifiers;

    fn titles(sections: &[HelpSection]) -> Vec<&str> {
        sections.iter().map(|s| s.title).collect()
    }

    #[test]
    fn the_active_tab_comes_first() {
        assert_eq!(
            titles(&sections(Tab::Disk, true)),
            [
                "Everywhere",
                "Disk tab",
                "Docker tab",
                "Function keys",
                "Dialogs",
                "Mouse"
            ]
        );
        assert_eq!(
            titles(&sections(Tab::Docker, true))[1..3],
            ["Docker tab", "Disk tab"]
        );
        assert!(!titles(&sections(Tab::Disk, false)).contains(&"Docker tab"));
    }

    #[test]
    fn function_keys_are_listed() {
        let help = sections(Tab::Disk, false);
        let keys = &help
            .iter()
            .find(|s| s.title == "Function keys")
            .unwrap()
            .keys;
        assert_eq!(keys[0], ("F1".to_owned(), "help"));
        assert!(
            keys.iter()
                .any(|(key, action)| key == "F10" && *action == "quit")
        );
    }

    #[test]
    fn keys_scroll_within_bounds_and_others_close() {
        let mut help = HelpDialog::new(Tab::Disk, true);
        help.max_scroll = 10;
        help.height = 4;
        let mut press = |code| help.handle_key(KeyEvent::new(code, KeyModifiers::NONE));
        assert!(press(KeyCode::Up));
        assert!(press(KeyCode::PageDown));
        assert!(press(KeyCode::Down));
        assert!(press(KeyCode::End));
        assert!(!press(KeyCode::Esc));
        assert!(!press(KeyCode::F(1)));
        assert!(!press(KeyCode::Char('?')));
        assert_eq!(help.scroll, 10, "End stops at the last page");
        help.handle_key(KeyEvent::from(KeyCode::Home));
        assert_eq!(help.scroll, 0);
        help.handle_key(KeyEvent::from(KeyCode::PageDown));
        assert_eq!(help.scroll, 4);
    }

    #[test]
    fn the_wheel_scrolls_and_a_click_closes() {
        let mut help = HelpDialog::new(Tab::Disk, true);
        help.max_scroll = 100;
        let event = |kind| MouseEvent {
            kind,
            column: 0,
            row: 0,
            modifiers: KeyModifiers::NONE,
        };
        assert!(help.handle_mouse(event(MouseEventKind::ScrollDown)));
        assert_eq!(help.scroll, WHEEL_STEP);
        assert!(help.handle_mouse(event(MouseEventKind::Moved)));
        assert!(!help.handle_mouse(event(MouseEventKind::Down(MouseButton::Left))));
    }
}
