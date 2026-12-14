//! Parallel filesystem scanner.
//!
//! Directories are read concurrently with rayon: each directory lists its
//! entries, hands them over as one [`Listing`] and then scans its
//! subdirectories in parallel. Listings are sent while the scan runs, so
//! [`crate::tree::Tree`] can grow from them and be browsed before the scan
//! is over.

use std::collections::HashSet;
use std::ffi::OsString;
use std::fs::{self, Metadata};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use rayon::prelude::*;

/// What kind of filesystem entry a node represents.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryKind {
    File,
    Dir,
    /// Symlinks, sockets, FIFOs, devices: counted with their own size, never followed.
    Other,
}

/// One entry of a directory, with its own size only: a subdirectory's
/// contents come later, in its own [`Listing`].
#[derive(Debug)]
pub struct Entry {
    pub name: OsString,
    pub kind: EntryKind,
    /// Logical size (`st_size`).
    pub apparent: u64,
    /// Allocated size on disk (`st_blocks * 512`).
    pub disk: u64,
}

/// Identifies a directory of the scan until its own listing arrives. The
/// root is [`DirToken::ROOT`]; the others are numbered as they are found.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DirToken(usize);

impl DirToken {
    pub const ROOT: DirToken = DirToken(0);

    pub fn index(self) -> usize {
        self.0
    }

    #[cfg(test)]
    pub fn for_tests(index: usize) -> Self {
        DirToken(index)
    }
}

/// Identifies a file that has several hard links: its device and inode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct LinkKey {
    pub dev: u64,
    pub ino: u64,
}

/// A name of a file that has several hard links, among the entries of a
/// [`Listing`]. The file's size is counted at one of its names only; the
/// others are listed with size 0.
#[derive(Debug, Clone)]
pub struct HardLink {
    /// Position of the name among the listing's entries.
    pub index: usize,
    pub key: LinkKey,
    /// The file's sizes, whether or not they are counted at this name.
    pub apparent: u64,
    pub disk: u64,
    /// Whether this is the name the file's size is counted at.
    pub counted: bool,
}

/// The entries of one directory. Each directory scanned gets exactly one,
/// even when empty or unreadable, sent before the listings of its
/// subdirectories.
#[derive(Debug)]
pub struct Listing {
    pub dir: DirToken,
    /// Files, subdirectories and other entries, in the order read.
    pub entries: Vec<Entry>,
    /// Token of the first subdirectory among `entries`; the next ones
    /// follow in order.
    pub first_subdir: DirToken,
    /// The entries that are names of files with several hard links.
    pub links: Vec<HardLink>,
}

impl Listing {
    /// The subdirectories among the entries, each with its token.
    pub fn subdirs(&self) -> impl Iterator<Item = (&Entry, DirToken)> {
        self.entries
            .iter()
            .filter(|entry| entry.kind == EntryKind::Dir)
            .zip(self.first_subdir.0..)
            .map(|(entry, token)| (entry, DirToken(token)))
    }
}

/// Counters updated while the scan runs, read by the UI to show progress.
#[derive(Debug, Default)]
pub struct Progress {
    pub files: AtomicU64,
    pub dirs: AtomicU64,
    pub errors: AtomicU64,
}

impl Progress {
    fn add_error(&self) {
        self.errors.fetch_add(1, Ordering::Relaxed);
    }
}

#[derive(Debug, Clone, Default)]
pub struct ScanOptions {
    /// Descend into directories that live on a different filesystem than the root.
    pub cross_mounts: bool,
}

/// A scan of one root, ready to run.
pub struct Scanner {
    root: PathBuf,
    meta: Metadata,
    opts: ScanOptions,
    /// Multiply-linked files already counted, at first those counted
    /// outside the root (see [`Scanner::with_counted_links`]).
    counted_links: Mutex<HashSet<LinkKey>>,
}

struct Ctx<'a> {
    opts: &'a ScanOptions,
    progress: &'a Progress,
    emit: &'a (dyn Fn(Listing) + Sync),
    root_dev: u64,
    /// Next [`DirToken`] to hand out.
    next_token: AtomicUsize,
    counted_links: &'a Mutex<HashSet<LinkKey>>,
}

impl Scanner {
    /// Reads the metadata of `root`; failing to is the only error of a scan.
    pub fn new(root: &Path, opts: ScanOptions) -> io::Result<Self> {
        Ok(Scanner {
            root: root.to_path_buf(),
            meta: fs::symlink_metadata(root)?,
            opts,
            counted_links: Mutex::default(),
        })
    }

    /// Treats the multiply-linked files in `keys` as already counted, e.g.
    /// at a name outside the root when a folder is scanned again: their
    /// names below the root then get size 0.
    pub fn with_counted_links(mut self, keys: HashSet<LinkKey>) -> Self {
        self.counted_links = Mutex::new(keys);
        self
    }

    pub fn is_dir(&self) -> bool {
        self.meta.is_dir()
    }

    /// Roughly what the scan will find on disk, when that can be known
    /// beforehand: the space in use on the root's filesystem, when the root
    /// is where that filesystem is mounted and the scan stays on it.
    /// Otherwise (a folder inside a filesystem, or crossing mounts) the
    /// filesystem's usage says nothing about the root.
    pub fn expected_disk(&self) -> Option<u64> {
        if self.opts.cross_mounts || !self.meta.is_dir() {
            return None;
        }
        let root = fs::canonicalize(&self.root).ok()?;
        if let Some(parent) = root.parent() {
            let parent = fs::symlink_metadata(parent).ok()?;
            if device_id(&parent) == device_id(&self.meta) {
                return None;
            }
        }
        used_space(&root)
    }

    /// The root itself, named by its full path. When it is a directory, its
    /// listing carries [`DirToken::ROOT`].
    pub fn root_entry(&self) -> Entry {
        let (apparent, disk) = sizes(&self.meta);
        Entry {
            name: self.root.as_os_str().to_owned(),
            kind: kind_of(&self.meta),
            apparent,
            disk,
        }
    }

    /// Scans everything below the root, passing each directory's listing
    /// to `emit` as soon as it is read. Unreadable entries are skipped and
    /// counted in [`Progress::errors`].
    ///
    /// Call it from inside a rayon pool with a generous stack size (see
    /// `app`): recursion depth follows directory depth.
    pub fn run(&self, progress: &Progress, emit: &(dyn Fn(Listing) + Sync)) {
        let ctx = Ctx {
            opts: &self.opts,
            progress,
            emit,
            root_dev: device_id(&self.meta),
            next_token: AtomicUsize::new(DirToken::ROOT.0 + 1),
            counted_links: &self.counted_links,
        };
        if self.meta.is_dir() {
            scan_dir(self.root.clone(), DirToken::ROOT, &ctx);
        } else {
            count_file(&self.meta, &ctx);
        }
    }
}

fn scan_dir(path: PathBuf, token: DirToken, ctx: &Ctx) {
    ctx.progress.dirs.fetch_add(1, Ordering::Relaxed);
    // Every directory gets a listing, even one that is empty or cannot be
    // read: the UI waits for it to stop showing the directory as being read.
    let entries = match fs::read_dir(&path) {
        Ok(entries) => entries,
        Err(_) => {
            ctx.progress.add_error();
            (ctx.emit)(Listing {
                dir: token,
                entries: Vec::new(),
                first_subdir: token,
                links: Vec::new(),
            });
            return;
        }
    };

    let mut listed = Vec::new();
    let mut subdirs = Vec::new();
    let mut links = Vec::new();
    for entry in entries {
        let Ok(entry) = entry else {
            ctx.progress.add_error();
            continue;
        };
        // `DirEntry::metadata` does not follow symlinks.
        let Ok(meta) = entry.metadata() else {
            ctx.progress.add_error();
            continue;
        };
        let (apparent, disk) = if meta.is_dir() {
            if !ctx.opts.cross_mounts && device_id(&meta) != ctx.root_dev {
                continue;
            }
            subdirs.push(entry.path());
            sizes(&meta)
        } else {
            let (apparent, disk) = sizes(&meta);
            match count_file(&meta, ctx) {
                Some((key, counted)) => {
                    links.push(HardLink {
                        index: listed.len(),
                        key,
                        apparent,
                        disk,
                        counted,
                    });
                    if counted { (apparent, disk) } else { (0, 0) }
                }
                None => (apparent, disk),
            }
        };
        listed.push(Entry {
            name: entry.file_name(),
            kind: kind_of(&meta),
            apparent,
            disk,
        });
    }
    let first_subdir = ctx.next_token.fetch_add(subdirs.len(), Ordering::Relaxed);
    (ctx.emit)(Listing {
        dir: token,
        entries: listed,
        first_subdir: DirToken(first_subdir),
        links,
    });
    subdirs
        .into_par_iter()
        .enumerate()
        .for_each(|(i, path)| scan_dir(path, DirToken(first_subdir + i), ctx));
}

/// Counts a non-directory entry. For a file with several hard links,
/// returns its key and whether its size is counted at this name: only at
/// the first one found, the others get size 0.
fn count_file(meta: &Metadata, ctx: &Ctx) -> Option<(LinkKey, bool)> {
    ctx.progress.files.fetch_add(1, Ordering::Relaxed);
    let key = hardlink_key(meta)?;
    let first = ctx
        .counted_links
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .insert(key);
    Some((key, first))
}

fn kind_of(meta: &Metadata) -> EntryKind {
    if meta.is_dir() {
        EntryKind::Dir
    } else if meta.is_file() {
        EntryKind::File
    } else {
        EntryKind::Other
    }
}

#[cfg(unix)]
fn sizes(meta: &Metadata) -> (u64, u64) {
    use std::os::unix::fs::MetadataExt;
    (meta.len(), meta.blocks() * 512)
}

#[cfg(not(unix))]
fn sizes(meta: &Metadata) -> (u64, u64) {
    (meta.len(), meta.len())
}

#[cfg(unix)]
fn device_id(meta: &Metadata) -> u64 {
    use std::os::unix::fs::MetadataExt;
    meta.dev()
}

#[cfg(not(unix))]
fn device_id(_meta: &Metadata) -> u64 {
    0
}

/// Space in use on the filesystem holding `path`, as `df` counts it.
#[cfg(unix)]
fn used_space(path: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut stat = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: `path` is a NUL-terminated string and `stat` is large enough
    // for the result, which is only read once the call succeeded.
    let stat = unsafe {
        if libc::statvfs(path.as_ptr(), stat.as_mut_ptr()) != 0 {
            return None;
        }
        stat.assume_init()
    };
    // The field types vary between platforms.
    #[allow(clippy::unnecessary_cast)]
    let (blocks, free, block_size) = (
        stat.f_blocks as u64,
        stat.f_bfree as u64,
        stat.f_frsize as u64,
    );
    Some(blocks.saturating_sub(free).saturating_mul(block_size))
}

#[cfg(not(unix))]
fn used_space(_path: &Path) -> Option<u64> {
    None
}

#[cfg(unix)]
fn hardlink_key(meta: &Metadata) -> Option<LinkKey> {
    use std::os::unix::fs::MetadataExt;
    (meta.nlink() > 1).then(|| LinkKey {
        dev: meta.dev(),
        ino: meta.ino(),
    })
}

#[cfg(not(unix))]
fn hardlink_key(_meta: &Metadata) -> Option<LinkKey> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::File;
    use std::io::Write;

    fn write_file(path: &Path, len: usize) {
        File::create(path)
            .unwrap()
            .write_all(&vec![b'x'; len])
            .unwrap();
    }

    /// Runs a scan of `root` and returns its listings in the order sent.
    fn listings(root: &Path, progress: &Progress) -> Vec<Listing> {
        let scanner = Scanner::new(root, ScanOptions::default()).unwrap();
        let sent = Mutex::new(Vec::new());
        scanner.run(progress, &|listing| sent.lock().unwrap().push(listing));
        sent.into_inner().unwrap()
    }

    #[cfg(unix)]
    #[test]
    fn only_a_mount_point_knows_what_to_expect() {
        // `/` is always where a filesystem is mounted.
        let root = Scanner::new(Path::new("/"), ScanOptions::default()).unwrap();
        assert!(root.expected_disk().is_some_and(|used| used > 0));
        let crossing = ScanOptions { cross_mounts: true };
        let root = Scanner::new(Path::new("/"), crossing).unwrap();
        assert_eq!(root.expected_disk(), None);
        // A folder inside a filesystem.
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("inner")).unwrap();
        let inner = Scanner::new(&dir.path().join("inner"), ScanOptions::default()).unwrap();
        assert_eq!(inner.expected_disk(), None);
    }

    fn names(listing: &Listing) -> Vec<String> {
        let mut names: Vec<String> = listing
            .entries
            .iter()
            .map(|e| e.name.to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn lists_each_directory_once_parents_first() {
        let dir = tempfile::tempdir().unwrap();
        write_file(&dir.path().join("a.txt"), 100);
        fs::create_dir_all(dir.path().join("sub/deeper")).unwrap();
        write_file(&dir.path().join("sub/b.bin"), 1000);
        write_file(&dir.path().join("sub/deeper/c.bin"), 10);
        fs::create_dir(dir.path().join("empty")).unwrap();

        let progress = Progress::default();
        let sent = listings(dir.path(), &progress);

        // The empty folder sends an empty listing.
        assert_eq!(sent.len(), 4);
        let (_, empty_token) = sent[0].subdirs().find(|(e, _)| e.name == "empty").unwrap();
        let empty = sent.iter().find(|l| l.dir == empty_token).unwrap();
        assert!(empty.entries.is_empty());
        assert_eq!(sent[0].dir, DirToken::ROOT);
        assert_eq!(names(&sent[0]), ["a.txt", "empty", "sub"]);
        let (sub, sub_token) = sent[0].subdirs().find(|(e, _)| e.name == "sub").unwrap();
        assert_eq!(sub.kind, EntryKind::Dir);
        let own = fs::symlink_metadata(dir.path().join("sub")).unwrap().len();
        assert_eq!(sub.apparent, own, "a folder's entry has its own size only");

        let sub_listing = sent.iter().position(|l| l.dir == sub_token).unwrap();
        assert_eq!(names(&sent[sub_listing]), ["b.bin", "deeper"]);
        let (_, deeper_token) = sent[sub_listing].subdirs().next().unwrap();
        let deeper_listing = sent.iter().position(|l| l.dir == deeper_token).unwrap();
        assert!(sub_listing < deeper_listing);
        assert_eq!(sent[deeper_listing].entries[0].apparent, 10);

        assert_eq!(progress.files.load(Ordering::Relaxed), 3);
        assert_eq!(progress.dirs.load(Ordering::Relaxed), 4);
        assert_eq!(progress.errors.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn tokens_are_unique() {
        let dir = tempfile::tempdir().unwrap();
        for a in 0..4 {
            for b in 0..4 {
                fs::create_dir_all(dir.path().join(format!("{a}/{b}"))).unwrap();
                write_file(&dir.path().join(format!("{a}/{b}/f")), 1);
            }
        }
        let sent = listings(dir.path(), &Progress::default());
        let tokens: HashSet<DirToken> = sent
            .iter()
            .flat_map(|l| l.subdirs().map(|(_, token)| token))
            .collect();
        assert_eq!(tokens.len(), 20);
        assert!(!tokens.contains(&DirToken::ROOT));
        let listed: HashSet<DirToken> = sent.iter().map(|l| l.dir).collect();
        assert_eq!(listed.len(), 21);
    }

    #[cfg(unix)]
    #[test]
    fn counts_hardlinks_once() {
        let dir = tempfile::tempdir().unwrap();
        write_file(&dir.path().join("orig"), 4096);
        fs::hard_link(dir.path().join("orig"), dir.path().join("link")).unwrap();

        let progress = Progress::default();
        let sent = listings(dir.path(), &progress);
        let file_bytes: u64 = sent[0].entries.iter().map(|e| e.apparent).sum();
        assert_eq!(file_bytes, 4096);
        assert_eq!(sent[0].entries.len(), 2);
        assert_eq!(progress.files.load(Ordering::Relaxed), 2);

        // Both names are reported, with the file's sizes, one as counted.
        let links = &sent[0].links;
        assert_eq!(links.len(), 2);
        assert_eq!(links[0].key, links[1].key);
        assert!(links.iter().all(|l| l.apparent == 4096));
        assert_eq!(links.iter().filter(|l| l.counted).count(), 1);
        let counted = links.iter().find(|l| l.counted).unwrap();
        assert_eq!(sent[0].entries[counted.index].apparent, 4096);
    }

    #[cfg(unix)]
    #[test]
    fn links_counted_elsewhere_are_not_counted_again() {
        let dir = tempfile::tempdir().unwrap();
        write_file(&dir.path().join("orig"), 4096);
        fs::hard_link(dir.path().join("orig"), dir.path().join("link")).unwrap();
        let key = hardlink_key(&fs::symlink_metadata(dir.path().join("orig")).unwrap()).unwrap();

        let scanner = Scanner::new(dir.path(), ScanOptions::default())
            .unwrap()
            .with_counted_links(HashSet::from([key]));
        let sent = Mutex::new(Vec::new());
        scanner.run(&Progress::default(), &|listing| {
            sent.lock().unwrap().push(listing)
        });
        let sent = sent.into_inner().unwrap();
        assert!(sent[0].entries.iter().all(|e| e.apparent == 0));
        assert!(sent[0].links.iter().all(|l| !l.counted));
    }

    #[cfg(unix)]
    #[test]
    fn does_not_follow_symlinks() {
        let dir = tempfile::tempdir().unwrap();
        let target = tempfile::tempdir().unwrap();
        write_file(&target.path().join("big"), 50_000);
        std::os::unix::fs::symlink(target.path(), dir.path().join("link")).unwrap();

        let sent = listings(dir.path(), &Progress::default());
        assert_eq!(sent.len(), 1, "the link's target is not listed");
        let link = &sent[0].entries[0];
        assert_eq!(link.kind, EntryKind::Other);
        assert!(link.apparent < 50_000);
    }

    #[test]
    fn a_file_root_has_no_listing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("alone.bin");
        write_file(&path, 300);
        let scanner = Scanner::new(&path, ScanOptions::default()).unwrap();
        let root = scanner.root_entry();
        assert_eq!((root.kind, root.apparent), (EntryKind::File, 300));
        let progress = Progress::default();
        scanner.run(&progress, &|_| panic!("no listing expected"));
        assert_eq!(progress.files.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn a_missing_root_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        assert!(Scanner::new(&dir.path().join("missing"), ScanOptions::default()).is_err());
    }
}
