//! The disk scan running in the background, and how its listings reach
//! the tree the disk tab shows.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow};

use crate::extensions::{self, ExtStat, ExtensionTable};
use crate::i18n::tr;
use crate::scan::{DirToken, Listing, Progress, ScanOptions, Scanner};
use crate::tree::{NodeId, Tree};

/// Stack size for scanner threads: recursion depth follows directory depth.
const SCAN_STACK_SIZE: usize = 64 * 1024 * 1024;

/// How often what the scan found is added to the tree on screen: often
/// enough to look live, rarely enough for the list not to reshuffle faster
/// than it can be read, and to bound how often the treemap is repainted.
const REFRESH: Duration = Duration::from_millis(250);

/// Longest time spent adding listings at once. The UI thread does it, so
/// keys are still answered promptly when a fast scan sends a lot; what is
/// left is added right after the next screen update.
const BUDGET: Duration = Duration::from_millis(30);

/// Where the scan of the disk tab is.
pub enum ScanState {
    Running(ScanJob),
    /// The scan is over; it found `entries` entries.
    Done {
        time: Duration,
        errors: u64,
        entries: u64,
    },
}

enum ScanEvent {
    /// A listing, with the extension totals of its files, which the scanner
    /// threads work out in parallel.
    Listing(Listing, Vec<ExtStat>),
    /// Sent last, once every listing was.
    Finished,
}

/// A scan running on a background thread, sending each directory's
/// listing as soon as it is read.
pub struct ScanJob {
    pub progress: Arc<Progress>,
    pub started: Instant,
    /// Roughly what the scan will find on disk, when known beforehand: the
    /// progress bar compares it with what was found so far.
    pub expected: Option<u64>,
    rx: Receiver<ScanEvent>,
    grafter: Grafter,
    last_refresh: Option<Instant>,
    /// Whether the last [`ScanJob::receive`] ran out of time with listings
    /// left to add.
    behind: bool,
}

/// What [`ScanJob::receive`] found.
#[derive(Debug, PartialEq, Eq)]
pub enum Received {
    /// Nothing new, or not time to refresh yet.
    Nothing,
    /// Listings were added to the tree, maybe not all those sent so far.
    Some,
    /// The scan is over and everything it found is in the tree.
    Finished,
}

impl ScanJob {
    /// Reads the root and starts scanning below it. Returns the tree, which
    /// holds only the root until listings are received.
    pub fn start(root: &Path, opts: ScanOptions, threads: Option<usize>) -> Result<(Tree, Self)> {
        let scanner =
            Scanner::new(root, opts).with_context(|| tr!("cannot scan {}", root.display()))?;
        let tree = Tree::new(scanner.root_entry(), root.to_path_buf());
        let expected = scanner.expected_disk();
        let mut job = ScanJob::spawn(scanner, &tree, tree.root(), threads)?;
        job.expected = expected;
        Ok((tree, job))
    }

    /// Runs `scanner` on background threads; its listings go below the
    /// folder `into`, which must be empty: the whole tree's root at first,
    /// or a folder that is read again.
    pub fn spawn(
        scanner: Scanner,
        tree: &Tree,
        into: NodeId,
        threads: Option<usize>,
    ) -> Result<Self> {
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(threads.unwrap_or(0))
            .stack_size(SCAN_STACK_SIZE)
            .thread_name(|i| format!("scan-{i}"))
            .build()
            .context(tr!("cannot start scanner threads"))?;
        let progress = Arc::new(Progress::default());
        let (tx, rx) = mpsc::channel();

        let scan_progress = Arc::clone(&progress);
        thread::Builder::new()
            .name("scan".into())
            .stack_size(SCAN_STACK_SIZE)
            .spawn(move || {
                pool.install(|| {
                    // Sending fails only if the user quit mid-scan.
                    scanner.run(&scan_progress, &|listing| {
                        let stats = extensions::tally(&listing.entries);
                        let _ = tx.send(ScanEvent::Listing(listing, stats));
                    });
                });
                let _ = tx.send(ScanEvent::Finished);
            })
            .context(tr!("cannot start scan thread"))?;

        Ok(ScanJob {
            progress,
            started: Instant::now(),
            expected: None,
            rx,
            grafter: Grafter::new(tree, into),
            last_refresh: None,
            behind: false,
        })
    }

    pub fn errors(&self) -> u64 {
        self.progress.errors.load(Ordering::Relaxed)
    }

    /// Whether the folder `id` is still being read: its own listing, or
    /// that of a folder below it, has not been added to the tree yet.
    pub fn is_reading(&self, id: NodeId) -> bool {
        self.grafter.pending.contains_key(&id)
    }

    /// How far the scan has got, from 0 to 1, when what it will find is
    /// known beforehand: `found` is what it found so far, on disk. Short of
    /// 1 until it is over, as the estimate may be a little off.
    pub fn fraction(&self, found: u64) -> Option<f64> {
        let expected = self.expected?;
        Some(estimate(found, expected))
    }

    /// Whether listings are waiting to be added: then the caller should
    /// call [`ScanJob::receive`] again as soon as the screen is updated.
    pub fn is_behind(&self) -> bool {
        self.behind
    }

    /// Adds what the scan sent since the last call to `tree` and
    /// `extensions`: at most once every [`REFRESH`] unless it is behind,
    /// and for at most [`BUDGET`]. Neither is re-sorted: that is up to the
    /// caller.
    pub fn receive(
        &mut self,
        tree: &mut Tree,
        extensions: &mut ExtensionTable,
    ) -> Result<Received> {
        let now = Instant::now();
        if !self.behind && self.last_refresh.is_some_and(|last| now - last < REFRESH) {
            return Ok(Received::Nothing);
        }
        self.behind = false;
        let mut received = Received::Nothing;
        loop {
            if now.elapsed() >= BUDGET {
                self.behind = true;
                break;
            }
            match self.rx.try_recv() {
                Ok(ScanEvent::Listing(listing, stats)) => {
                    self.grafter.add(tree, listing);
                    extensions.merge(stats);
                    received = Received::Some;
                }
                Ok(ScanEvent::Finished) => return Ok(Received::Finished),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    return Err(anyhow!(tr!("the scan thread crashed")));
                }
            }
        }
        // The pause between refreshes counts from one that added something.
        if received == Received::Some {
            self.last_refresh = Some(now);
        }
        Ok(received)
    }
}

/// Highest fraction shown before the scan is over.
const MAX_ESTIMATE: f64 = 0.99;

fn estimate(found: u64, expected: u64) -> f64 {
    if expected == 0 {
        return MAX_ESTIMATE;
    }
    (found as f64 / expected as f64).min(MAX_ESTIMATE)
}

/// Adds listings to the tree, below the node of the directory each one
/// lists.
struct Grafter {
    /// The node of each directory a listing announced, by token, until its
    /// own listing arrives.
    dirs: Vec<Option<NodeId>>,
    /// For each folder still being read, how many folders at or below it
    /// wait for their listing. Folders above the scanned one count too.
    /// Only the folders being read are here, not the whole tree.
    pending: HashMap<NodeId, usize>,
}

impl Grafter {
    /// Adds the root's listing to the folder `root` of `tree`.
    fn new(tree: &Tree, root: NodeId) -> Self {
        let mut dirs = vec![None; DirToken::ROOT.index() + 1];
        dirs[DirToken::ROOT.index()] = Some(root);
        let mut grafter = Grafter {
            dirs,
            pending: HashMap::new(),
        };
        grafter.shift_pending(tree, root, 1, 0);
        grafter
    }

    /// Adds `add` to the pending count of `from` and of every folder above
    /// it, and takes `sub` away, forgetting folders that no longer wait.
    fn shift_pending(&mut self, tree: &Tree, from: NodeId, add: usize, sub: usize) {
        if add == sub {
            return;
        }
        let mut current = Some(from);
        while let Some(id) = current {
            let count = self.pending.entry(id).or_default();
            *count = *count + add - sub;
            if *count == 0 {
                self.pending.remove(&id);
            }
            current = tree.parent(id);
        }
    }

    fn add(&mut self, tree: &mut Tree, listing: Listing) {
        let Some(parent) = self
            .dirs
            .get_mut(listing.dir.index())
            .and_then(Option::take)
        else {
            debug_assert!(false, "listing of an unknown directory");
            return;
        };
        // Tokens are handed out in parallel, so listings may announce them
        // out of order.
        let mut token = listing.first_subdir.index();
        let end = token + listing.subdirs().count();
        if self.dirs.len() < end {
            self.dirs.resize(end, None);
        }
        let ids: Vec<NodeId> = tree.add_children(parent, listing.entries).collect();
        let mut subdirs = 0;
        for &id in &ids {
            if tree.node(id).is_dir() {
                self.dirs[token] = Some(id);
                self.pending.insert(id, 1);
                token += 1;
                subdirs += 1;
            }
        }
        // The folder no longer waits for its own listing, but for those of
        // its subfolders.
        self.shift_pending(tree, parent, subdirs, 1);
        for link in &listing.links {
            tree.add_link(ids[link.index], link);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;
    use std::ffi::OsString;
    use std::fs::{self, File};
    use std::io::Write;
    use std::path::PathBuf;

    use crate::scan::{Entry, EntryKind};
    use crate::tree::SizeMode;

    fn entry(name: &str, kind: EntryKind, size: u64) -> Entry {
        Entry {
            name: name.into(),
            kind,
            apparent: size,
            disk: size,
        }
    }

    fn listing(dir: usize, first_subdir: usize, entries: Vec<Entry>) -> Listing {
        Listing {
            dir: DirToken::for_tests(dir),
            entries,
            first_subdir: DirToken::for_tests(first_subdir),
            links: Vec::new(),
        }
    }

    #[test]
    fn listings_find_their_folder_in_any_order() {
        let mut tree = Tree::new(entry("/r", EntryKind::Dir, 0), PathBuf::from("/r"));
        let mut grafter = Grafter::new(&tree, tree.root());
        // The root announces folders 1 and 2; folder 2 then announces 4 and
        // folder 1 announces 3, each in parallel, and 4's listing arrives
        // before 3's.
        let steps = [
            listing(
                0,
                1,
                vec![
                    entry("a", EntryKind::Dir, 0),
                    entry("x.bin", EntryKind::File, 1),
                    entry("b", EntryKind::Dir, 0),
                ],
            ),
            listing(2, 4, vec![entry("b1", EntryKind::Dir, 0)]),
            listing(4, 5, vec![entry("deep.txt", EntryKind::File, 7)]),
            listing(1, 3, vec![entry("a1", EntryKind::Dir, 0)]),
            listing(3, 5, vec![entry("other.txt", EntryKind::File, 20)]),
        ];
        for step in steps {
            grafter.add(&mut tree, step);
        }
        tree.sort_grown(SizeMode::Disk);

        let path_of = |name: &str| {
            tree.descendants(tree.root())
                .find(|&id| *tree.node(id).name == *OsString::from(name))
                .map(|id| tree.path(id))
                .unwrap()
        };
        assert_eq!(path_of("deep.txt"), PathBuf::from("/r/b/b1/deep.txt"));
        assert_eq!(path_of("other.txt"), PathBuf::from("/r/a/a1/other.txt"));
        assert_eq!(tree.node(tree.root()).disk, 28);
        assert_eq!(tree.node(tree.root()).files, 3);
    }

    #[test]
    fn folders_spin_until_everything_below_them_is_read() {
        let mut tree = Tree::new(entry("/r", EntryKind::Dir, 0), PathBuf::from("/r"));
        let root = tree.root();
        let mut grafter = Grafter::new(&tree, root);
        assert!(grafter.pending.contains_key(&root));
        let find = |tree: &Tree, name: &str| {
            tree.descendants(tree.root())
                .find(|&id| *tree.node(id).name == *OsString::from(name))
                .unwrap()
        };
        let waiting = |grafter: &Grafter, tree: &Tree, names: &[&str]| {
            let mut found: Vec<String> = grafter
                .pending
                .keys()
                .map(|&id| tree.node(id).name.to_string_lossy().into_owned())
                .collect();
            found.sort();
            assert_eq!(found, names);
        };

        let first = vec![
            entry("a", EntryKind::Dir, 0),
            entry("b", EntryKind::Dir, 0),
            entry("x.bin", EntryKind::File, 1),
        ];
        grafter.add(&mut tree, listing(0, 1, first));
        waiting(&grafter, &tree, &["/r", "a", "b"]);
        assert_eq!(grafter.pending[&root], 2);

        grafter.add(
            &mut tree,
            listing(1, 3, vec![entry("a1", EntryKind::Dir, 0)]),
        );
        waiting(&grafter, &tree, &["/r", "a", "a1", "b"]);
        // An empty folder is read at once.
        grafter.add(&mut tree, listing(2, 4, Vec::new()));
        waiting(&grafter, &tree, &["/r", "a", "a1"]);
        assert_eq!(grafter.pending[&find(&tree, "a")], 1);
        grafter.add(
            &mut tree,
            listing(3, 4, vec![entry("f", EntryKind::File, 2)]),
        );
        assert!(grafter.pending.is_empty());
    }

    #[test]
    fn estimates_stop_short_of_the_end() {
        assert_eq!(estimate(0, 100), 0.0);
        assert_eq!(estimate(50, 100), 0.5);
        assert_eq!(estimate(100, 100), MAX_ESTIMATE);
        assert_eq!(estimate(300, 100), MAX_ESTIMATE);
        assert_eq!(estimate(10, 0), MAX_ESTIMATE);
    }

    #[cfg(unix)]
    fn write_file(path: &Path, len: usize) {
        File::create(path)
            .unwrap()
            .write_all(&vec![b'x'; len])
            .unwrap();
    }

    /// Sizes and file count of everything below `path`, read the simple
    /// way: sequentially, without the scanner.
    #[cfg(unix)]
    fn reference(path: &Path, seen: &mut HashSet<(u64, u64)>) -> (u64, u64, u64) {
        use std::os::unix::fs::MetadataExt;
        let meta = fs::symlink_metadata(path).unwrap();
        if !meta.is_dir() {
            if meta.nlink() > 1 && !seen.insert((meta.dev(), meta.ino())) {
                return (0, 0, 1);
            }
            return (meta.len(), meta.blocks() * 512, 1);
        }
        let mut total = (meta.len(), meta.blocks() * 512, 0);
        for entry in fs::read_dir(path).unwrap() {
            let (apparent, disk, files) = reference(&entry.unwrap().path(), seen);
            total = (total.0 + apparent, total.1 + disk, total.2 + files);
        }
        total
    }

    #[cfg(unix)]
    #[test]
    fn a_scan_fills_the_tree_like_a_full_scan() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for a in 0..6 {
            for b in 0..5 {
                let folder = root.join(format!("d{a}/e{b}"));
                fs::create_dir_all(&folder).unwrap();
                for f in 0..8 {
                    let ext = ["txt", "bin", "JPG"][f % 3];
                    write_file(
                        &folder.join(format!("f{f}.{ext}")),
                        (a + 1) * (b + 1) * f * 97,
                    );
                }
            }
        }
        fs::hard_link(root.join("d1/e1/f7.bin"), root.join("d5/e4/twin.bin")).unwrap();
        std::os::unix::fs::symlink(root.join("d0"), root.join("d4/link")).unwrap();
        fs::create_dir(root.join("d2/void")).unwrap();

        let (mut tree, mut job) = ScanJob::start(root, ScanOptions::default(), Some(2)).unwrap();
        let mut extensions = ExtensionTable::default();
        while job.receive(&mut tree, &mut extensions).unwrap() != Received::Finished {
            tree.sort_grown(SizeMode::Disk);
            thread::sleep(Duration::from_millis(5));
        }
        tree.sort_grown(SizeMode::Disk);
        extensions.sort(SizeMode::Disk);

        let mut seen = HashSet::new();
        let (apparent, disk, files) = reference(root, &mut seen);
        let top = tree.node(tree.root());
        assert_eq!((top.apparent, top.disk, top.files), (apparent, disk, files));
        // Root, 6 + 30 + 1 folders, 240 files, the hard link and the symlink.
        assert_eq!(tree.len(), 1 + 37 + 240 + 2);
        // No folder is left spinning, not even the empty one.
        assert!(job.grafter.pending.is_empty());
        assert_eq!(job.errors(), 0);
        let ext_files: u64 = extensions.stats().iter().map(|s| s.files).sum();
        assert_eq!(ext_files, files);
        let ext_apparent: u64 = extensions.stats().iter().map(|s| s.apparent).sum();
        let dirs_apparent: u64 = tree
            .descendants(tree.root())
            .map(|id| tree.node(id))
            .filter(|n| n.is_dir())
            .map(|n| {
                n.apparent
                    - n.children
                        .iter()
                        .map(|&c| tree.node(c).apparent)
                        .sum::<u64>()
            })
            .sum();
        assert_eq!(ext_apparent + dirs_apparent, apparent);

        // Every folder is sorted as a full sort would leave it.
        for id in tree.descendants(tree.root()) {
            let sizes: Vec<u64> = tree
                .children(id)
                .iter()
                .map(|&c| tree.node(c).disk)
                .collect();
            assert!(sizes.is_sorted_by(|a, b| a >= b), "{:?}", tree.path(id));
        }
    }
}
