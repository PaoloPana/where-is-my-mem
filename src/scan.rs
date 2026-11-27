//! Parallel filesystem scanner.
//!
//! Directories are read concurrently with rayon: each directory lists its
//! entries, records files immediately and recurses into subdirectories in
//! parallel. The result is a plain recursive [`ScanNode`] tree, which
//! [`crate::tree::Tree::from_scan`] then flattens into an arena.

use std::collections::HashSet;
use std::ffi::OsString;
use std::fs::{self, Metadata};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use rayon::prelude::*;

/// What kind of filesystem entry a node represents.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryKind {
    File,
    Dir,
    /// Symlinks, sockets, FIFOs, devices: counted with their own size, never followed.
    Other,
}

/// One entry of the scanned tree. For directories, sizes and counts include
/// the whole subtree (plus the directory's own size).
#[derive(Debug)]
pub struct ScanNode {
    pub name: OsString,
    pub kind: EntryKind,
    /// Logical size (`st_size`).
    pub apparent: u64,
    /// Allocated size on disk (`st_blocks * 512`).
    pub disk: u64,
    /// Number of non-directory entries in the subtree.
    pub files: u64,
    pub children: Vec<ScanNode>,
}

/// Counters updated while the scan runs, read by the UI to show progress.
#[derive(Debug, Default)]
pub struct Progress {
    pub files: AtomicU64,
    pub dirs: AtomicU64,
    pub bytes: AtomicU64,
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

struct Ctx<'a> {
    opts: &'a ScanOptions,
    progress: &'a Progress,
    root_dev: u64,
    /// `(device, inode)` of multiply-linked files already counted.
    seen_hardlinks: Mutex<HashSet<(u64, u64)>>,
}

/// Scans `root` recursively. Unreadable entries are skipped and counted in
/// [`Progress::errors`]; only a failure to stat `root` itself is an error.
///
/// Call it from inside a rayon pool with a generous stack size (see
/// `main.rs`): recursion depth follows directory depth.
pub fn scan(root: &Path, opts: &ScanOptions, progress: &Progress) -> io::Result<ScanNode> {
    let meta = fs::symlink_metadata(root)?;
    let ctx = Ctx {
        opts,
        progress,
        root_dev: device_id(&meta),
        seen_hardlinks: Mutex::new(HashSet::new()),
    };
    let name = root.as_os_str().to_owned();
    if meta.is_dir() {
        Ok(scan_dir(root.to_path_buf(), name, &meta, &ctx))
    } else {
        Ok(file_node(name, &meta, &ctx))
    }
}

fn scan_dir(path: PathBuf, name: OsString, meta: &Metadata, ctx: &Ctx) -> ScanNode {
    ctx.progress.dirs.fetch_add(1, Ordering::Relaxed);
    let (apparent, disk) = sizes(meta);
    let mut node = ScanNode {
        name,
        kind: EntryKind::Dir,
        apparent,
        disk,
        files: 0,
        children: Vec::new(),
    };

    let entries = match fs::read_dir(&path) {
        Ok(entries) => entries,
        Err(_) => {
            ctx.progress.add_error();
            return node;
        }
    };

    let mut subdirs = Vec::new();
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
        if meta.is_dir() {
            if !ctx.opts.cross_mounts && device_id(&meta) != ctx.root_dev {
                continue;
            }
            subdirs.push((entry.path(), entry.file_name(), meta));
        } else {
            node.children.push(file_node(entry.file_name(), &meta, ctx));
        }
    }

    let dirs: Vec<ScanNode> = subdirs
        .into_par_iter()
        .map(|(path, name, meta)| scan_dir(path, name, &meta, ctx))
        .collect();
    node.children.extend(dirs);

    for child in &node.children {
        node.apparent += child.apparent;
        node.disk += child.disk;
        node.files += child.files;
    }
    node
}

fn file_node(name: OsString, meta: &Metadata, ctx: &Ctx) -> ScanNode {
    ctx.progress.files.fetch_add(1, Ordering::Relaxed);
    // A file with several hard links is counted once; its other names get size 0.
    let first_link = match hardlink_key(meta) {
        Some(key) => ctx
            .seen_hardlinks
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(key),
        None => true,
    };
    let (apparent, disk) = if first_link { sizes(meta) } else { (0, 0) };
    ctx.progress.bytes.fetch_add(disk, Ordering::Relaxed);
    ScanNode {
        name,
        kind: if meta.is_file() {
            EntryKind::File
        } else {
            EntryKind::Other
        },
        apparent,
        disk,
        files: 1,
        children: Vec::new(),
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

#[cfg(unix)]
fn hardlink_key(meta: &Metadata) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    (meta.nlink() > 1).then(|| (meta.dev(), meta.ino()))
}

#[cfg(not(unix))]
fn hardlink_key(_meta: &Metadata) -> Option<(u64, u64)> {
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

    #[test]
    fn sums_apparent_sizes_and_counts_files() {
        let dir = tempfile::tempdir().unwrap();
        write_file(&dir.path().join("a.txt"), 100);
        fs::create_dir(dir.path().join("sub")).unwrap();
        write_file(&dir.path().join("sub/b.bin"), 1000);
        write_file(&dir.path().join("sub/c.bin"), 10);

        let progress = Progress::default();
        let root = scan(dir.path(), &ScanOptions::default(), &progress).unwrap();

        assert_eq!(root.kind, EntryKind::Dir);
        assert_eq!(root.files, 3);
        assert_eq!(root.children.len(), 2);
        let sub = root.children.iter().find(|c| c.name == "sub").unwrap();
        assert_eq!(sub.files, 2);
        // Directory sizes include the directory entries themselves.
        let own = fs::symlink_metadata(dir.path().join("sub")).unwrap().len();
        assert_eq!(sub.apparent, own + 1010);
        assert_eq!(progress.files.load(Ordering::Relaxed), 3);
        assert_eq!(progress.dirs.load(Ordering::Relaxed), 2);
        assert_eq!(progress.errors.load(Ordering::Relaxed), 0);
    }

    #[cfg(unix)]
    #[test]
    fn counts_hardlinks_once() {
        let dir = tempfile::tempdir().unwrap();
        write_file(&dir.path().join("orig"), 4096);
        fs::hard_link(dir.path().join("orig"), dir.path().join("link")).unwrap();

        let root = scan(dir.path(), &ScanOptions::default(), &Progress::default()).unwrap();
        let file_bytes: u64 = root.children.iter().map(|c| c.apparent).sum();
        assert_eq!(file_bytes, 4096);
        assert_eq!(root.files, 2);
    }

    #[cfg(unix)]
    #[test]
    fn does_not_follow_symlinks() {
        let dir = tempfile::tempdir().unwrap();
        let target = tempfile::tempdir().unwrap();
        write_file(&target.path().join("big"), 50_000);
        std::os::unix::fs::symlink(target.path(), dir.path().join("link")).unwrap();

        let root = scan(dir.path(), &ScanOptions::default(), &Progress::default()).unwrap();
        let link = &root.children[0];
        assert_eq!(link.kind, EntryKind::Other);
        assert!(link.children.is_empty());
        assert!(link.apparent < 50_000);
    }
}
