//! Reading a folder of the disk tab again, to see changes made on disk
//! since the scan without scanning everything.
//!
//! The folder keeps its node: its old entries are detached and the scan of
//! the folder fills it again through the same listings as the first scan,
//! so it grows on screen the same way. The current folder, the selection
//! and the marks inside it named old entries: they are saved as names and
//! found again among the new entries as these arrive.

use std::ffi::OsString;
use std::time::Duration;

use anyhow::Result;

use super::super::Status;
use super::super::scanning::{Received, ScanJob};
use super::{Browser, file_name};
use crate::format::{decimal, human_size};
use crate::i18n::tr;
use crate::scan::{LinkKey, Scanner};
use crate::tree::{NodeId, SizeMode, Tree};

/// A folder being read again.
pub struct Rescan {
    pub job: ScanJob,
    /// The folder read again; it keeps its node.
    pub folder: NodeId,
    /// Its name, for the footer and the summary.
    pub name: String,
    /// The name of the folder asked for, when it no longer exists and the
    /// closest folder above it is read instead.
    gone: Option<String>,
    /// The folder's sizes before, apparent and on disk.
    before: (u64, u64),
    /// Multiply-linked files whose size was counted at a name that was in
    /// the folder: if the scan does not find one again, another name takes
    /// the size once it is over.
    orphans: Vec<LinkKey>,
    place: Place,
}

/// Where the user was inside the folder being read again, by name, to find
/// it again as the new entries arrive.
struct Place {
    /// Names from the folder down to the current folder, if it was inside
    /// (empty when it was the folder itself), until all are found.
    current: Option<Vec<OsString>>,
    /// Name of the entry the user had selected there.
    selected: Option<OsString>,
    /// Names from the folder down to each marked entry below it, until found.
    marks: Vec<Vec<OsString>>,
    /// The current folder as last set here: if the user went elsewhere or
    /// chose an entry meanwhile, the place is no longer followed.
    shown: NodeId,
}

impl Browser {
    pub fn is_rescanning(&self) -> bool {
        self.rescan.is_some()
    }

    /// Reads again the selected entry if it is a folder, otherwise the
    /// current folder.
    pub(super) fn rescan_selected(&mut self) {
        let target = self
            .selected_id()
            .filter(|&id| self.tree.node(id).is_dir())
            .unwrap_or(self.current);
        self.start_rescan(target);
    }

    /// Reads `target` again, or the closest folder above it if it is no
    /// longer a folder on disk. Refused while the scan or another rescan
    /// runs: their listings would be added to entries being replaced.
    pub(super) fn start_rescan(&mut self, target: NodeId) {
        if self.is_scanning() {
            self.status = Some(Status::Error(
                tr!("Wait for the scan to finish to rescan: it is still reading folders")
                    .to_owned(),
            ));
            return;
        }
        if let Some(rescan) = &self.rescan {
            self.status = Some(Status::Error(tr!(
                "Already rescanning {}: wait for it to finish",
                rescan.name
            )));
            return;
        }
        let (folder, scanner) = match self.closest_folder(target) {
            Ok(found) => found,
            Err(e) => {
                self.status = Some(Status::Error(e));
                return;
            }
        };
        let own = scanner.root_entry();
        let counted = self.tree.links_counted_outside(folder);
        let scanner = scanner.with_counted_links(counted);
        let mut job = match ScanJob::spawn(scanner, &self.tree, folder, self.threads) {
            Ok(job) => job,
            Err(e) => {
                self.status = Some(Status::Error(tr!("Cannot rescan: {}", format!("{e:#}"))));
                return;
            }
        };

        let name = display_name(&self.tree, folder);
        let gone = (folder != target).then(|| display_name(&self.tree, target));
        let place = self.save_place(folder);
        let node = self.tree.node(folder);
        let before = (node.apparent, node.disk);
        // The folder is probably about as large as it was.
        job.expected = Some(node.disk);
        self.extensions
            .remove_subtree(&self.tree, folder, self.mode);
        let orphans = self.tree.clear(folder, own.apparent, own.disk);
        self.forget_treemap();
        self.show_growth();
        self.status = gone
            .as_ref()
            .map(|gone| Status::Info(tr!("{} no longer exists: rescanning {}", gone, name)));
        self.rescan = Some(Rescan {
            job,
            folder,
            name,
            gone,
            before,
            orphans,
            place,
        });
    }

    /// `id` if it is still a folder on disk, otherwise the closest folder
    /// above it that is, with a scanner ready to read it.
    fn closest_folder(&self, id: NodeId) -> Result<(NodeId, Scanner), String> {
        let mut folder = id;
        loop {
            let path = self.tree.path(folder);
            let reason = match Scanner::new(&path, self.opts.clone()) {
                Ok(scanner) if scanner.is_dir() => return Ok((folder, scanner)),
                Ok(_) => tr!("it is no longer a folder").to_owned(),
                Err(e) => e.to_string(),
            };
            match self.tree.node(folder).parent {
                Some(parent) => folder = parent,
                None => return Err(tr!("Cannot rescan {}: {}", path.display(), reason)),
            }
        }
    }

    /// Saves where the user is inside `folder`, whose entries are about to
    /// be replaced, and shows `folder` meanwhile if the current folder was
    /// below it. Marks below it are taken off until found again.
    fn save_place(&mut self, folder: NodeId) -> Place {
        let mut place = Place {
            current: None,
            selected: None,
            marks: Vec::new(),
            shown: folder,
        };
        if let Some(names) = self.tree.names_below(folder, self.current) {
            place.current = Some(names);
            if self.selection_chosen {
                place.selected = self
                    .selected_id()
                    .map(|id| self.tree.node(id).name.to_os_string());
            }
            self.current = folder;
            self.selected = 0;
            self.selection_chosen = false;
            self.list_offset = 0;
        }
        let tree = &self.tree;
        let (below, kept) = self
            .marked
            .drain()
            .partition(|&id| id != folder && tree.is_within(id, folder));
        self.marked = kept;
        place.marks = below
            .into_iter()
            .filter_map(|id| tree.names_below(folder, id))
            .collect();
        place
    }

    /// Adds what the rescan found since the last call, then goes back to
    /// where the user was as far as the new entries allow. Once it is over,
    /// what was not found again is dropped and the footer sums it up.
    pub(super) fn check_rescan(&mut self) -> Result<()> {
        let Some(rescan) = &mut self.rescan else {
            return Ok(());
        };
        let finished = match rescan.job.receive(&mut self.tree, &mut self.extensions)? {
            Received::Nothing => return Ok(()),
            Received::Some => false,
            Received::Finished => true,
        };
        if finished {
            for id in self.tree.settle_links(std::mem::take(&mut rescan.orphans)) {
                let node = self.tree.node(id);
                self.extensions
                    .add_size(node.name, node.apparent, node.disk);
            }
        }
        self.show_growth();
        self.follow_place();
        if finished && let Some(rescan) = self.rescan.take() {
            self.drop_vanished_highlight();
            let node = self.tree.node(rescan.folder);
            self.status = Some(rescan_summary(
                &rescan,
                rescan.job.started.elapsed(),
                rescan.job.errors(),
                (node.apparent, node.disk),
                self.mode,
            ));
        }
        Ok(())
    }

    /// Restores the marks found again, and goes back to the folder and
    /// entry the user was on as far as they arrived, unless the user went
    /// elsewhere or chose another entry meanwhile.
    fn follow_place(&mut self) {
        let Some(rescan) = &mut self.rescan else {
            return;
        };
        let (tree, place) = (&self.tree, &mut rescan.place);
        place.marks.retain(|names| {
            let (id, depth) = tree.follow(rescan.folder, names);
            let found = depth == names.len();
            if found {
                self.marked.insert(id);
            }
            !found
        });

        if self.current != place.shown || self.selection_chosen {
            place.current = None;
            place.selected = None;
            return;
        }
        if let Some(names) = &place.current {
            let (id, depth) = tree.follow(rescan.folder, names);
            if id != self.current {
                self.current = id;
                self.selected = 0;
                self.list_offset = 0;
                place.shown = id;
            }
            if depth < names.len() {
                return;
            }
            place.current = None;
        }
        if let Some(name) = &place.selected
            && let Some(id) = tree.child_named(self.current, name)
        {
            self.selected = tree
                .children(self.current)
                .iter()
                .position(|&e| e == id)
                .unwrap_or(0);
            self.selection_chosen = true;
            place.selected = None;
        }
    }

    /// Forgets the marks a rescan has yet to find again; false if there
    /// were none.
    pub(super) fn clear_pending_marks(&mut self) -> bool {
        self.rescan
            .as_mut()
            .is_some_and(|rescan| !std::mem::take(&mut rescan.place.marks).is_empty())
    }
}

/// How a folder is named in the footer: by its last path component.
fn display_name(tree: &Tree, id: NodeId) -> String {
    file_name(&tree.path(id))
}

/// How a rescan went, for the footer.
fn rescan_summary(
    rescan: &Rescan,
    time: Duration,
    errors: u64,
    after: (u64, u64),
    mode: SizeMode,
) -> Status {
    let size = |(apparent, disk): (u64, u64)| match mode {
        SizeMode::Disk => disk,
        SizeMode::Apparent => apparent,
    };
    let (before, after) = (size(rescan.before), size(after));
    let change = if before == after {
        tr!("unchanged").to_owned()
    } else {
        tr!("was {}", human_size(before))
    };
    let what = match &rescan.gone {
        Some(gone) => tr!("{} no longer exists; rescanned {}", gone, rescan.name),
        None => tr!("Rescanned {}", rescan.name),
    };
    let text = tr!(
        "{} in {}s: {} ({})",
        what,
        decimal(time.as_secs_f64(), 1),
        human_size(after),
        change
    );
    match errors {
        0 => Status::Info(text),
        1 => Status::Error(tr!("{} · 1 entry could not be read", text)),
        n => Status::Error(tr!("{} · {} entries could not be read", text, n)),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, HashSet};
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::thread;

    use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    use super::*;
    use crate::scan::ScanOptions;

    fn write(path: &Path, len: usize) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, vec![b'x'; len]).unwrap();
    }

    /// The disk tab of `root` once its scan is over.
    fn scanned(root: &Path) -> Browser {
        let mut browser =
            Browser::start(root, ScanOptions::default(), SizeMode::Disk, Some(2)).unwrap();
        while browser.is_scanning() {
            browser.check_scan().unwrap();
            thread::sleep(Duration::from_millis(5));
        }
        browser
    }

    fn finish_rescan(browser: &mut Browser) {
        while browser.is_rescanning() {
            browser.check_scan().unwrap();
            thread::sleep(Duration::from_millis(5));
        }
    }

    fn key(browser: &mut Browser, code: KeyCode) {
        browser.handle_key(KeyEvent::new(code, KeyModifiers::NONE));
    }

    /// The node at `path` below the root, if the tree has one.
    fn find(browser: &Browser, path: &str) -> Option<NodeId> {
        let names: Vec<OsString> = path.split('/').map(OsString::from).collect();
        let (id, depth) = browser.tree.follow(browser.tree.root(), &names);
        (depth == names.len()).then_some(id)
    }

    fn relative(browser: &Browser, id: NodeId) -> String {
        let names = browser.tree.names_below(browser.tree.root(), id).unwrap();
        let names: Vec<_> = names.iter().map(|n| n.to_string_lossy()).collect();
        names.join("/")
    }

    /// Every entry reachable from the root with its sizes and file count,
    /// in the order each folder lists them, and the extension statistics.
    type Snapshot = (
        Vec<(PathBuf, u64, u64, u64)>,
        BTreeMap<String, (u64, u64, u64)>,
    );

    fn snapshot(browser: &Browser) -> Snapshot {
        let tree = &browser.tree;
        let mut entries = Vec::new();
        let mut stack = vec![tree.root()];
        while let Some(id) = stack.pop() {
            let node = tree.node(id);
            entries.push((tree.path(id), node.apparent, node.disk, node.files));
            stack.extend(tree.children(id).iter().rev());
        }
        let stats = browser
            .extensions
            .stats()
            .iter()
            .map(|s| (s.ext.clone(), (s.files, s.apparent, s.disk)))
            .collect();
        (entries, stats)
    }

    #[cfg(unix)]
    #[test]
    fn a_rescan_matches_a_fresh_scan_and_keeps_the_place() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(&root.join("keep/a.txt"), 100);
        write(&root.join("work/big.bin"), 5000);
        write(&root.join("work/old.log"), 300);
        write(&root.join("work/sub/deep.txt"), 50);
        write(&root.join("work/sub/zzz.txt"), 10);
        write(&root.join("work/sub/gone/x.dat"), 10);
        let mut browser = scanned(root);

        // Inside work/sub, on zzz.txt, with marks inside and outside work.
        let sub = find(&browser, "work/sub").unwrap();
        browser.current = sub;
        let zzz = find(&browser, "work/sub/zzz.txt").unwrap();
        browser.select(browser.position_of(zzz));
        for path in ["work/big.bin", "work/sub/gone", "keep/a.txt", "work"] {
            let id = find(&browser, path).unwrap();
            browser.toggle_mark(id);
        }
        let work = find(&browser, "work").unwrap();
        let old_big = find(&browser, "work/big.bin").unwrap();

        fs::remove_file(root.join("work/old.log")).unwrap();
        write(&root.join("work/big.bin"), 9000);
        write(&root.join("work/new.md"), 70);
        write(&root.join("work/sub/more/y.txt"), 20);
        fs::remove_dir_all(root.join("work/sub/gone")).unwrap();

        browser.start_rescan(work);
        assert!(browser.is_rescanning());
        assert_eq!(browser.current, work, "shown while its entries arrive");
        finish_rescan(&mut browser);

        assert_eq!(snapshot(&browser), snapshot(&scanned(root)));
        assert!(!browser.tree.is_attached(old_big));
        assert_eq!(relative(&browser, browser.current), "work/sub");
        assert_eq!(browser.selected_id(), find(&browser, "work/sub/zzz.txt"));
        let marked: HashSet<String> = browser
            .marked
            .iter()
            .map(|&id| relative(&browser, id))
            .collect();
        assert_eq!(
            marked,
            HashSet::from(["work/big.bin".into(), "keep/a.txt".into(), "work".into()]),
            "the mark on a folder that is gone is dropped"
        );
        assert!(matches!(&browser.status, Some(Status::Info(text))
            if text.starts_with("Rescanned work in ")));
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_gone_from_disk_falls_back_to_the_closest_one() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(&root.join("work/sub/inner/deep.txt"), 50);
        write(&root.join("work/other.txt"), 500);
        let mut browser = scanned(root);
        browser.current = find(&browser, "work/sub/inner").unwrap();
        browser.select(0);

        fs::remove_dir_all(root.join("work/sub")).unwrap();
        // `R` reads the current folder, which is gone: its parent's parent
        // is the closest one left.
        key(&mut browser, KeyCode::Char('R'));
        assert!(matches!(&browser.status, Some(Status::Info(text))
            if text == "inner no longer exists: rescanning work"));
        finish_rescan(&mut browser);

        assert_eq!(snapshot(&browser), snapshot(&scanned(root)));
        assert_eq!(relative(&browser, browser.current), "work");
        assert!(matches!(&browser.status, Some(Status::Info(text))
            if text.starts_with("inner no longer exists; rescanned work in ")));
    }

    #[cfg(unix)]
    #[test]
    fn hard_links_are_counted_once_across_rescans() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(&root.join("inside/a.bin"), 40_000);
        fs::create_dir(root.join("outside")).unwrap();
        fs::hard_link(root.join("inside/a.bin"), root.join("outside/link.bin")).unwrap();
        let mut browser = scanned(root);

        // Whichever name the scan counted, the one left takes the size.
        fs::remove_file(root.join("inside/a.bin")).unwrap();
        let inside = find(&browser, "inside").unwrap();
        browser.start_rescan(inside);
        finish_rescan(&mut browser);
        assert_eq!(snapshot(&browser), snapshot(&scanned(root)));

        // A new name inside for a file counted outside counts nothing.
        fs::hard_link(root.join("outside/link.bin"), root.join("inside/b.bin")).unwrap();
        browser.start_rescan(inside);
        finish_rescan(&mut browser);
        let top = browser.tree.node(browser.tree.root());
        let fresh = scanned(root);
        let fresh_top = fresh.tree.node(fresh.tree.root());
        assert_eq!((top.disk, top.files), (fresh_top.disk, fresh_top.files));
        assert_eq!(snapshot(&browser).1, snapshot(&fresh).1);
        let b = find(&browser, "inside/b.bin").unwrap();
        assert_eq!(browser.tree.node(b).disk, 0);

        // Rescanning the root gives a fresh scan's totals too.
        let root_id = browser.tree.root();
        browser.start_rescan(root_id);
        finish_rescan(&mut browser);
        let top = browser.tree.node(browser.tree.root());
        assert_eq!((top.disk, top.files), (fresh_top.disk, fresh_top.files));
    }

    #[test]
    fn rescans_wait_for_the_scan_and_the_trash_for_rescans() {
        let dir = tempfile::tempdir().unwrap();
        write(&dir.path().join("sub/file"), 10);
        let mut browser =
            Browser::start(dir.path(), ScanOptions::default(), SizeMode::Disk, Some(1)).unwrap();
        key(&mut browser, KeyCode::Char('r'));
        assert!(!browser.is_rescanning());
        assert!(matches!(&browser.status, Some(Status::Error(text)) if text.contains("scan")));

        while browser.is_scanning() {
            browser.check_scan().unwrap();
            thread::sleep(Duration::from_millis(5));
        }
        // `r` on the selected folder.
        let sub = browser.selected_id().unwrap();
        key(&mut browser, KeyCode::Char('r'));
        assert_eq!(browser.rescan.as_ref().map(|r| r.folder), Some(sub));
        key(&mut browser, KeyCode::Char('R'));
        assert!(matches!(&browser.status, Some(Status::Error(text)) if text.contains("Already")));
        key(&mut browser, KeyCode::Char('d'));
        assert!(browser.overlay.is_none());
        assert!(matches!(&browser.status, Some(Status::Error(text)) if text.contains("rescan")));

        // Marks waiting to be found again go with Esc's unmarking.
        browser
            .rescan
            .as_mut()
            .unwrap()
            .place
            .marks
            .push(vec!["file".into()]);
        assert!(browser.clear_marks());
        finish_rescan(&mut browser);
        assert!(browser.marked.is_empty());
    }

    #[test]
    fn a_missing_root_cannot_be_rescanned() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        write(&root.join("file"), 10);
        let mut browser = scanned(&root);
        fs::remove_dir_all(&root).unwrap();
        key(&mut browser, KeyCode::Char('R'));
        assert!(!browser.is_rescanning());
        assert!(matches!(&browser.status, Some(Status::Error(text))
            if text.starts_with("Cannot rescan")));
        assert_eq!(
            browser.tree.node(browser.tree.root()).files,
            1,
            "left as it was"
        );
    }

    #[test]
    fn summaries() {
        let dir = tempfile::tempdir().unwrap();
        write(&dir.path().join("file"), 10);
        let browser = scanned(dir.path());
        let job = ScanJob::spawn(
            Scanner::new(dir.path(), ScanOptions::default()).unwrap(),
            &browser.tree,
            browser.tree.root(),
            Some(1),
        )
        .unwrap();
        let rescan = Rescan {
            job,
            folder: browser.tree.root(),
            name: "photos".into(),
            gone: None,
            before: (0, 2048),
            orphans: Vec::new(),
            place: Place {
                current: None,
                selected: None,
                marks: Vec::new(),
                shown: browser.tree.root(),
            },
        };
        let text = |status: Status| match status {
            Status::Info(t) => format!("info: {t}"),
            Status::Error(t) => format!("error: {t}"),
        };
        let second = Duration::from_secs(1);
        assert_eq!(
            text(rescan_summary(
                &rescan,
                second,
                0,
                (0, 1024),
                SizeMode::Disk
            )),
            "info: Rescanned photos in 1.0s: 1.0 KiB (was 2.0 KiB)"
        );
        assert_eq!(
            text(rescan_summary(
                &rescan,
                second,
                2,
                (0, 2048),
                SizeMode::Disk
            )),
            "error: Rescanned photos in 1.0s: 2.0 KiB (unchanged) · 2 entries could not be read"
        );
    }
}
