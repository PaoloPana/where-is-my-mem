//! Arena-backed directory tree, grown while the scan runs.
//!
//! Nodes live in one `Vec` and refer to each other by [`NodeId`], which keeps
//! the tree compact and lets the UI walk both down (children) and up
//! (parent) without reference counting. Nodes are only ever appended, so a
//! `NodeId` keeps naming the same entry while the tree grows. Entries that
//! leave the tree (moved to the trash, or replaced by a rescan) are only
//! detached: they stay in the arena, unreachable from the root.
//!
//! A disk can hold tens of millions of entries, so a node is kept small:
//! 40 bytes, with no allocation of its own. Names are packed one after the
//! other in a single buffer, and only folders, a small part of the entries,
//! get a list of children and a file count, in a table of their own.

use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::i18n::tr;
use crate::links::HardLinks;
use crate::scan::{Entry, EntryKind, HardLink, LinkKey};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct NodeId(u32);

impl NodeId {
    fn index(self) -> usize {
        self.0 as usize
    }

    #[cfg(test)]
    pub fn for_tests(index: u32) -> Self {
        NodeId(index)
    }
}

/// Which size the tree is measured and sorted by.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SizeMode {
    /// Space actually allocated on disk, like `du`.
    #[default]
    Disk,
    /// Logical file length, like `du --apparent-size`.
    Apparent,
}

impl SizeMode {
    pub fn toggled(self) -> Self {
        match self {
            SizeMode::Disk => SizeMode::Apparent,
            SizeMode::Apparent => SizeMode::Disk,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            SizeMode::Disk => tr!("disk usage"),
            SizeMode::Apparent => tr!("apparent size"),
        }
    }
}

/// A view of one entry of the tree, as [`Tree::node`] gives it.
#[derive(Debug, Clone, Copy)]
pub struct Node<'a> {
    pub name: &'a OsStr,
    pub kind: EntryKind,
    pub apparent: u64,
    pub disk: u64,
    /// Files in a folder and below it; 1 for any other entry.
    pub files: u64,
    pub parent: Option<NodeId>,
    /// Sorted by size (current [`SizeMode`]), largest first. Empty for
    /// anything but a folder.
    pub children: &'a [NodeId],
}

impl Node<'_> {
    pub fn size(&self, mode: SizeMode) -> u64 {
        match mode {
            SizeMode::Disk => self.disk,
            SizeMode::Apparent => self.apparent,
        }
    }

    pub fn is_dir(&self) -> bool {
        self.kind == EntryKind::Dir
    }
}

/// `Record::parent` of the root.
const NO_PARENT: u32 = u32::MAX;
/// `Record::folder` of an entry that is not a folder.
const NO_FOLDER: u32 = u32::MAX;

/// How the tree stores one entry.
#[derive(Debug)]
struct Record {
    apparent: u64,
    disk: u64,
    /// Where the name starts in [`Tree::names`].
    name_start: usize,
    name_len: u32,
    /// [`NO_PARENT`] for the root.
    parent: u32,
    /// Index in [`Tree::folders`], [`NO_FOLDER`] if not a folder.
    folder: u32,
    kind: EntryKind,
}

impl Record {
    fn parent(&self) -> Option<NodeId> {
        (self.parent != NO_PARENT).then_some(NodeId(self.parent))
    }
}

/// What only a folder has.
#[derive(Debug, Default)]
struct Folder {
    /// Sorted by size (current [`SizeMode`]), largest first.
    children: Vec<NodeId>,
    files: u64,
}

#[derive(Debug)]
pub struct Tree {
    nodes: Vec<Record>,
    /// The names of all nodes, one after the other, as
    /// [`OsStr::as_encoded_bytes`] gives them.
    names: Vec<u8>,
    folders: Vec<Folder>,
    /// Absolute path of the root node.
    root_path: PathBuf,
    /// Folders whose contents changed since the last sort: their children
    /// may be out of order. Always holds every folder above one it holds.
    grown: HashSet<NodeId>,
    /// The names of files with several hard links.
    links: HardLinks,
}

impl Tree {
    /// A tree holding only `root`, the entry found at `root_path`.
    pub fn new(root: Entry, root_path: PathBuf) -> Self {
        let mut tree = Tree {
            nodes: Vec::new(),
            names: Vec::new(),
            folders: Vec::new(),
            root_path,
            grown: HashSet::new(),
            links: HardLinks::default(),
        };
        tree.push(root, NO_PARENT);
        tree
    }

    /// Appends a node for `entry` below `parent`, without adding its size
    /// anywhere. Returns its file count.
    fn push(&mut self, entry: Entry, parent: u32) -> u64 {
        let name = entry.name.as_encoded_bytes();
        let name_len = u32::try_from(name.len()).expect("a name longer than 4 GB");
        let name_start = self.names.len();
        self.names.extend_from_slice(name);
        let folder = if entry.kind == EntryKind::Dir {
            let index = u32::try_from(self.folders.len())
                .ok()
                .filter(|&i| i != NO_FOLDER)
                .expect("more than 4 billion folders");
            self.folders.push(Folder::default());
            index
        } else {
            NO_FOLDER
        };
        self.nodes.push(Record {
            apparent: entry.apparent,
            disk: entry.disk,
            name_start,
            name_len,
            parent,
            folder,
            kind: entry.kind,
        });
        u64::from(entry.kind != EntryKind::Dir)
    }

    /// The name of a node, from [`Tree::names`].
    fn name_of(&self, record: &Record) -> &OsStr {
        let bytes = &self.names[record.name_start..][..record.name_len as usize];
        // SAFETY: these are exactly the bytes `as_encoded_bytes` gave for a
        // whole `OsStr` in `push`, in this same process.
        unsafe { OsStr::from_encoded_bytes_unchecked(bytes) }
    }

    fn folder(&self, id: NodeId) -> Option<&Folder> {
        self.folders.get(self.nodes[id.index()].folder as usize)
    }

    fn folder_mut(&mut self, id: NodeId) -> Option<&mut Folder> {
        self.folders.get_mut(self.nodes[id.index()].folder as usize)
    }

    /// Replaces `sub` with `add`, both (apparent, disk, files), in the
    /// totals of the folder `id` and every folder above it, and notes them
    /// as grown.
    fn add_up(&mut self, id: NodeId, sub: (u64, u64, u64), add: (u64, u64, u64)) {
        let mut current = Some(id);
        while let Some(at) = current {
            let record = &mut self.nodes[at.index()];
            // Every folder above holds `sub`, so nothing underflows.
            record.apparent = record.apparent - sub.0 + add.0;
            record.disk = record.disk - sub.1 + add.1;
            current = record.parent();
            if let Some(folder) = self.folder_mut(at) {
                folder.files = folder.files - sub.2 + add.2;
                self.grown.insert(at);
            }
        }
    }

    /// Adds `entries` to the folder `parent` and their sizes to it and every
    /// folder above it. Children are not re-sorted until
    /// [`Tree::sort_grown`]. Returns the new nodes, in the order of `entries`.
    ///
    /// `parent` must be attached: entries added below a detached folder
    /// would count in the folders it used to be in.
    pub fn add_children(
        &mut self,
        parent: NodeId,
        entries: Vec<Entry>,
    ) -> impl Iterator<Item = NodeId> + use<> {
        let first = self.nodes.len();
        let (mut apparent, mut disk, mut files) = (0, 0, 0);
        assert!(
            entries.is_empty() || self.folder(parent).is_some(),
            "entries added to something that is not a folder"
        );
        for entry in entries {
            apparent += entry.apparent;
            disk += entry.disk;
            files += self.push(entry, parent.0);
        }
        // The last id is below `u32::MAX`, which stays free for `NO_PARENT`.
        let end = u32::try_from(self.nodes.len()).expect("more than 4 billion entries");
        let added = (first as u32..end).map(NodeId);
        if let Some(folder) = self.folder_mut(parent) {
            folder.children.extend(added.clone());
        }
        self.add_up(parent, (0, 0, 0), (apparent, disk, files));
        added
    }

    /// Records that the file `id` is the name `link` describes, among
    /// those of a file with several hard links.
    pub fn add_link(&mut self, id: NodeId, link: &HardLink) {
        self.links.add(id, link);
    }

    /// Empties the folder `id` so that it can be read again: its entries
    /// are detached, their sizes are subtracted from it and every folder
    /// above, and its own size becomes `apparent` and `disk`, as just read.
    /// The folders above are re-sorted by the next [`Tree::sort_grown`].
    ///
    /// Returns the files with several hard links whose size was counted
    /// below `id`: once the folder is read again, [`Tree::settle_links`]
    /// gives it to a remaining name if no new one took it.
    pub fn clear(&mut self, id: NodeId, apparent: u64, disk: u64) -> Vec<LinkKey> {
        let orphans = self.forget_links_below(id);
        // Detached nodes keep their parent, but are no longer its children.
        if let Some(folder) = self.folder_mut(id) {
            folder.children = Vec::new();
        }
        self.resize(id, apparent, disk, 0);
        orphans
    }

    /// Gives the size of each file in `orphans` that no name carries any
    /// more to one of its remaining names, and adds it to the folders
    /// above. Returns those names: the extension statistics count their
    /// size again.
    pub fn settle_links(&mut self, orphans: Vec<LinkKey>) -> Vec<NodeId> {
        if orphans.is_empty() {
            return Vec::new();
        }
        let revived = self.links.settle(orphans);
        revived
            .into_iter()
            .map(|(id, apparent, disk)| {
                self.resize(id, apparent, disk, 1);
                id
            })
            .collect()
    }

    /// The files with several hard links counted at a name outside the
    /// folder `id`: a scan of `id` must not count them again.
    pub fn links_counted_outside(&self, id: NodeId) -> HashSet<LinkKey> {
        self.links.counted_where(|name| !self.is_within(name, id))
    }

    /// Forgets the hard-linked names in `id` and below, which leave the
    /// tree, and returns the files whose size went with them.
    fn forget_links_below(&mut self, id: NodeId) -> Vec<LinkKey> {
        if self.links.is_empty() {
            return Vec::new();
        }
        let below: Vec<NodeId> = self.descendants(id).collect();
        self.links.forget(below)
    }

    /// Sets the sizes and file count of `id`, including what is below it,
    /// and applies the difference to every folder above, which are then
    /// re-sorted by the next [`Tree::sort_grown`]. Anything but a folder
    /// always counts 1 file.
    fn resize(&mut self, id: NodeId, apparent: u64, disk: u64, files: u64) {
        let node = self.node(id);
        let old = (node.apparent, node.disk, node.files);
        debug_assert!(node.is_dir() || files == 1, "a file counts 1 file");
        let record = &mut self.nodes[id.index()];
        record.apparent = apparent;
        record.disk = disk;
        if let Some(folder) = self.folder_mut(id) {
            folder.files = files;
            self.grown.insert(id);
        }
        if let Some(parent) = self.nodes[id.index()].parent() {
            self.add_up(parent, old, (apparent, disk, files));
        }
    }

    /// Whether entries were added in `id` or below it since the last sort.
    pub fn has_grown(&self, id: NodeId) -> bool {
        self.grown.contains(&id)
    }

    /// Re-sorts the children of the folders that grew since the last sort:
    /// the result is the same as [`Tree::sort`], at a fraction of the cost
    /// while the tree is being filled.
    pub fn sort_grown(&mut self, mode: SizeMode) {
        for id in std::mem::take(&mut self.grown) {
            self.sort_children(id, mode);
        }
    }

    pub fn root(&self) -> NodeId {
        NodeId(0)
    }

    /// Number of entries found so far, including detached ones.
    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    pub fn node(&self, id: NodeId) -> Node<'_> {
        let record = &self.nodes[id.index()];
        let folder = self.folder(id);
        Node {
            name: self.name_of(record),
            kind: record.kind,
            apparent: record.apparent,
            disk: record.disk,
            files: folder.map_or(1, |f| f.files),
            parent: record.parent(),
            children: folder.map_or(&[], |f| &f.children),
        }
    }

    pub fn children(&self, id: NodeId) -> &[NodeId] {
        self.folder(id).map_or(&[], |f| &f.children)
    }

    /// The folder holding `id`, cheaper than through [`Tree::node`].
    pub fn parent(&self, id: NodeId) -> Option<NodeId> {
        self.nodes[id.index()].parent()
    }

    /// `id` and every node below it, depth first.
    pub fn descendants(&self, id: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        let mut stack = vec![id];
        std::iter::from_fn(move || {
            let next = stack.pop()?;
            stack.extend_from_slice(self.children(next));
            Some(next)
        })
    }

    /// Re-sorts every directory's children by `mode`, largest first, ties by name.
    pub fn sort(&mut self, mode: SizeMode) {
        for i in 0..self.nodes.len() {
            self.sort_children(NodeId(i as u32), mode);
        }
        self.grown.clear();
    }

    fn sort_children(&mut self, id: NodeId, mode: SizeMode) {
        let Some(folder) = self.folder_mut(id) else {
            return;
        };
        let mut children = std::mem::take(&mut folder.children);
        children.sort_by(|&a, &b| {
            let (a, b) = (&self.nodes[a.index()], &self.nodes[b.index()]);
            let size = |r: &Record| match mode {
                SizeMode::Disk => r.disk,
                SizeMode::Apparent => r.apparent,
            };
            size(b)
                .cmp(&size(a))
                .then_with(|| self.name_of(a).cmp(self.name_of(b)))
        });
        if let Some(folder) = self.folder_mut(id) {
            folder.children = children;
        }
    }

    /// Removes `id` and its subtree from the tree, e.g. after it was moved to
    /// the trash: its sizes are subtracted from every ancestor and the
    /// ancestors are re-sorted among their siblings.
    ///
    /// The nodes stay in the arena but are no longer reachable from the
    /// root. The root itself cannot be detached. Returns the files with
    /// several hard links whose size went with the subtree, for
    /// [`Tree::settle_links`].
    pub fn detach(&mut self, id: NodeId, mode: SizeMode) -> Vec<LinkKey> {
        let Some(parent) = self.parent(id) else {
            return Vec::new();
        };
        let orphans = self.forget_links_below(id);
        let (apparent, disk, files) = {
            let node = self.node(id);
            (node.apparent, node.disk, node.files)
        };
        if let Some(folder) = self.folder_mut(parent) {
            folder.children.retain(|&c| c != id);
        }

        let mut ancestor = Some(parent);
        while let Some(current) = ancestor {
            let record = &mut self.nodes[current.index()];
            record.apparent = record.apparent.saturating_sub(apparent);
            record.disk = record.disk.saturating_sub(disk);
            ancestor = record.parent();
            if let Some(folder) = self.folder_mut(current) {
                folder.files = folder.files.saturating_sub(files);
            }
            if let Some(grandparent) = ancestor {
                self.sort_children(grandparent, mode);
            }
        }
        orphans
    }

    /// Whether `id` is still reachable from the root, i.e. neither it nor
    /// a folder above it was detached.
    pub fn is_attached(&self, id: NodeId) -> bool {
        let mut current = id;
        while let Some(parent) = self.parent(current) {
            if !self.children(parent).contains(&current) {
                return false;
            }
            current = parent;
        }
        current == self.root()
    }

    /// Whether `id` is `folder` or below it.
    pub fn is_within(&self, id: NodeId, folder: NodeId) -> bool {
        let mut current = Some(id);
        while let Some(at) = current {
            if at == folder {
                return true;
            }
            current = self.parent(at);
        }
        false
    }

    /// The entry of folder `id` named `name`, if any.
    pub fn child_named(&self, id: NodeId, name: &OsStr) -> Option<NodeId> {
        self.children(id)
            .iter()
            .copied()
            .find(|&child| self.node(child).name == name)
    }

    /// The names leading from `folder` down to `id`, which must be below
    /// it; empty for `folder` itself, `None` if `id` is not within it.
    pub fn names_below(&self, folder: NodeId, id: NodeId) -> Option<Vec<OsString>> {
        let mut names = Vec::new();
        let mut current = id;
        while current != folder {
            names.push(self.node(current).name.to_os_string());
            current = self.parent(current)?;
        }
        names.reverse();
        Some(names)
    }

    /// Follows `names` down from `folder` as far as the tree goes. Returns
    /// the deepest node reached and how many names led to it.
    pub fn follow(&self, folder: NodeId, names: &[OsString]) -> (NodeId, usize) {
        let mut current = folder;
        for (depth, name) in names.iter().enumerate() {
            match self.child_named(current, name) {
                Some(child) => current = child,
                None => return (current, depth),
            }
        }
        (current, names.len())
    }

    /// Whether a folder above `id` is in `set`.
    pub fn has_ancestor_in(&self, id: NodeId, set: &HashSet<NodeId>) -> bool {
        let mut current = id;
        while let Some(parent) = self.parent(current) {
            if set.contains(&parent) {
                return true;
            }
            current = parent;
        }
        false
    }

    /// Full filesystem path of a node.
    pub fn path(&self, id: NodeId) -> PathBuf {
        let mut names = Vec::new();
        let mut current = id;
        while let Some(parent) = self.parent(current) {
            names.push(self.node(current).name);
            current = parent;
        }
        let mut path = self.root_path.clone();
        path.extend(names.into_iter().rev());
        path
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tree::test_support::{build, dir, file};

    fn names(tree: &Tree, id: NodeId) -> Vec<String> {
        tree.children(id)
            .iter()
            .map(|&c| tree.node(c).name.to_string_lossy().into_owned())
            .collect()
    }

    /// Apparent and disk sizes disagree on purpose: `sparse.img` is a sparse
    /// file and `b.jpg` sits on a compressed filesystem.
    fn sample() -> Tree {
        let scan = dir(
            "/data",
            vec![
                file("small", 10, 4096),
                dir(
                    "photos",
                    vec![file("a.jpg", 5000, 8192), file("b.jpg", 7000, 4096)],
                ),
                file("sparse.img", 1_000_000, 4096),
                file("medium", 4097, 8192),
            ],
        );
        build(scan, SizeMode::Apparent)
    }

    #[test]
    fn children_sorted_largest_first() {
        let tree = sample();
        assert_eq!(tree.len(), 7);
        assert_eq!(
            names(&tree, tree.root()),
            ["sparse.img", "photos", "medium", "small"]
        );
        let photos = tree.children(tree.root())[1];
        assert_eq!(names(&tree, photos), ["b.jpg", "a.jpg"]);
    }

    #[test]
    fn resort_by_disk_usage() {
        let mut tree = sample();
        tree.sort(SizeMode::Disk);
        // "small" and "sparse.img" both use 4 KiB: ties are broken by name.
        assert_eq!(
            names(&tree, tree.root()),
            ["photos", "medium", "small", "sparse.img"]
        );
        let photos = tree.children(tree.root())[0];
        assert_eq!(names(&tree, photos), ["a.jpg", "b.jpg"]);
    }

    #[test]
    fn parent_links_and_paths() {
        let tree = sample();
        let photos = tree.children(tree.root())[1];
        let b = tree.children(photos)[0];
        assert_eq!(tree.node(b).parent, Some(photos));
        assert_eq!(tree.node(photos).parent, Some(tree.root()));
        assert_eq!(tree.path(b), PathBuf::from("/data/photos/b.jpg"));
        assert_eq!(tree.path(tree.root()), PathBuf::from("/data"));
    }

    #[test]
    fn descendants_cover_the_subtree() {
        let tree = sample();
        assert_eq!(tree.descendants(tree.root()).count(), 7);
        let photos = tree.children(tree.root())[1];
        let mut below: Vec<_> = tree
            .descendants(photos)
            .map(|id| tree.node(id).name.to_string_lossy().into_owned())
            .collect();
        below.sort();
        assert_eq!(below, ["a.jpg", "b.jpg", "photos"]);
    }

    #[test]
    fn detach_updates_ancestors_and_order() {
        let scan = dir(
            "/data",
            vec![
                dir(
                    "videos",
                    vec![
                        file("big.mp4", 9000, 9000),
                        dir("clips", vec![file("c.mp4", 500, 500)]),
                    ],
                ),
                dir("docs", vec![file("a.pdf", 3000, 3000)]),
            ],
        );
        let mut tree = build(scan, SizeMode::Disk);
        let root = tree.root();
        let videos = tree.children(root)[0];
        let big = tree.children(videos)[0];
        assert_eq!(names(&tree, root), ["videos", "docs"]);

        tree.detach(big, SizeMode::Disk);

        assert_eq!(names(&tree, videos), ["clips"]);
        assert_eq!(tree.node(videos).disk, 500);
        assert_eq!(tree.node(videos).files, 1);
        assert_eq!(tree.node(root).disk, 3500);
        assert_eq!(tree.node(root).apparent, 3500);
        assert_eq!(tree.node(root).files, 2);
        // "videos" shrank below "docs", so the root's children were re-sorted.
        assert_eq!(names(&tree, root), ["docs", "videos"]);
        assert_eq!(tree.descendants(root).count(), 6);
    }

    #[test]
    fn attachment_and_ancestors() {
        let mut tree = sample();
        let photos = tree.children(tree.root())[1];
        let b = tree.children(photos)[0];
        assert!(tree.is_attached(b));
        assert!(tree.has_ancestor_in(b, &HashSet::from([photos])));
        assert!(!tree.has_ancestor_in(photos, &HashSet::from([photos, b])));

        tree.detach(photos, SizeMode::Apparent);
        assert!(!tree.is_attached(photos));
        assert!(!tree.is_attached(b), "detached with its folder");
        assert!(tree.is_attached(tree.root()));
    }

    #[test]
    fn growing_adds_sizes_up_to_the_root() {
        let root = Entry {
            name: "/data".into(),
            kind: EntryKind::Dir,
            apparent: 1,
            disk: 1,
        };
        let mut tree = Tree::new(root, PathBuf::from("/data"));
        let entry = |name: &str, kind, size| Entry {
            name: name.into(),
            kind,
            apparent: size,
            disk: size,
        };
        let added: Vec<_> = tree
            .add_children(
                tree.root(),
                vec![
                    entry("small", EntryKind::File, 10),
                    entry("music", EntryKind::Dir, 2),
                ],
            )
            .collect();
        let music = added[1];
        assert_eq!(tree.node(music).files, 0);
        assert!(tree.has_grown(tree.root()));
        tree.sort_grown(SizeMode::Disk);
        assert!(!tree.has_grown(tree.root()));
        assert_eq!(names(&tree, tree.root()), ["small", "music"]);

        let song: Vec<_> = tree
            .add_children(music, vec![entry("song.mp3", EntryKind::File, 50)])
            .collect();
        assert_eq!(tree.node(song[0]).parent, Some(music));
        assert!(tree.has_grown(music) && tree.has_grown(tree.root()));
        assert_eq!(tree.node(music).disk, 52);
        assert_eq!(tree.node(tree.root()).disk, 63);
        assert_eq!(tree.node(tree.root()).files, 2);
        // Only the grown folders are re-sorted, which is enough.
        tree.sort_grown(SizeMode::Disk);
        assert_eq!(names(&tree, tree.root()), ["music", "small"]);
        assert_eq!(tree.path(song[0]), PathBuf::from("/data/music/song.mp3"));
    }

    #[test]
    fn sorting_what_grew_matches_a_full_sort() {
        // Grow the same tree in steps, sorting what grew after each one, and
        // switching the size mode midway.
        let mut tree = build(dir("/data", vec![]), SizeMode::Disk);
        let entry = |name: String, kind, apparent, disk| Entry {
            name: name.into(),
            kind,
            apparent,
            disk,
        };
        let mut folders = vec![tree.root()];
        for step in 0..40u64 {
            let parent = folders[(step * 7 % folders.len() as u64) as usize];
            let entries = vec![
                entry(format!("dir{step}"), EntryKind::Dir, 0, 0),
                entry(
                    format!("a{step}"),
                    EntryKind::File,
                    step * 31 % 17,
                    step % 5,
                ),
                entry(
                    format!("b{step}"),
                    EntryKind::File,
                    step % 3,
                    step * 13 % 11,
                ),
            ];
            let added: Vec<_> = tree.add_children(parent, entries).collect();
            folders.push(added[0]);
            if step == 20 {
                tree.sort(SizeMode::Apparent);
            } else if step % 3 == 0 {
                tree.sort_grown(SizeMode::Apparent);
            }
        }
        tree.sort_grown(SizeMode::Apparent);

        let order = |tree: &Tree| -> Vec<Vec<NodeId>> {
            (0..tree.len() as u32)
                .map(|i| tree.children(NodeId(i)).to_vec())
                .collect()
        };
        let grown = order(&tree);
        tree.sort(SizeMode::Apparent);
        assert_eq!(grown, order(&tree));
    }

    #[test]
    fn clearing_a_folder_takes_its_entries_off_every_folder_above() {
        let scan = dir(
            "/data",
            vec![
                dir(
                    "videos",
                    vec![
                        file("big.mp4", 9000, 9000),
                        dir("clips", vec![file("c.mp4", 500, 500)]),
                    ],
                ),
                dir("docs", vec![file("a.pdf", 3000, 3000)]),
            ],
        );
        let mut tree = build(scan, SizeMode::Disk);
        let root = tree.root();
        let videos = tree.children(root)[0];
        let clips = tree.children(videos)[1];
        let c = tree.children(clips)[0];

        // The folder's own entry now takes 7 bytes.
        let orphans = tree.clear(videos, 7, 7);
        assert!(orphans.is_empty());
        assert!(tree.children(videos).is_empty());
        assert_eq!(tree.node(videos).disk, 7);
        assert_eq!(tree.node(videos).files, 0);
        assert_eq!(tree.node(root).disk, 3007);
        assert_eq!(tree.node(root).files, 1);
        assert!(!tree.is_attached(clips) && !tree.is_attached(c));
        assert!(tree.is_attached(videos), "the folder keeps its node");
        assert!(tree.has_grown(videos) && tree.has_grown(root));
        tree.sort_grown(SizeMode::Disk);
        assert_eq!(names(&tree, root), ["docs", "videos"]);

        // Read again, it fills like the first time.
        let entry = |name: &str, kind, size| Entry {
            name: name.into(),
            kind,
            apparent: size,
            disk: size,
        };
        let added: Vec<_> = tree
            .add_children(
                videos,
                vec![
                    entry("clips", EntryKind::Dir, 0),
                    entry("new.mp4", EntryKind::File, 4000),
                ],
            )
            .collect();
        tree.add_children(added[0], vec![entry("c.mp4", EntryKind::File, 500)])
            .for_each(drop);
        tree.sort_grown(SizeMode::Disk);
        assert_eq!(names(&tree, root), ["videos", "docs"]);
        assert_eq!(names(&tree, videos), ["new.mp4", "clips"]);
        assert_eq!(tree.node(root).disk, 7507);
        assert_eq!(tree.node(root).files, 3);
        let path = [OsString::from("clips"), OsString::from("c.mp4")];
        let (found, depth) = tree.follow(videos, &path);
        assert_eq!(depth, 2);
        assert_ne!(found, c, "a new node for the same path");
        assert_eq!(tree.names_below(videos, found).unwrap(), path);
        assert_eq!(tree.names_below(clips, found), None);
    }

    #[test]
    fn the_root_can_be_cleared() {
        let mut tree = sample();
        tree.clear(tree.root(), 1, 2);
        let root = tree.node(tree.root());
        assert_eq!((root.apparent, root.disk, root.files), (1, 2, 0));
        assert_eq!(tree.descendants(tree.root()).count(), 1);
    }

    #[test]
    fn a_hard_linked_size_moves_to_a_name_left_in_the_tree() {
        let mut tree = build(
            dir("/data", vec![dir("a", vec![]), dir("b", vec![])]),
            SizeMode::Disk,
        );
        let root = tree.root();
        let (a, b) = (tree.children(root)[0], tree.children(root)[1]);
        let key = LinkKey { dev: 1, ino: 2 };
        let add_name = |tree: &mut Tree, folder, counted: bool| {
            let size = if counted { 800 } else { 0 };
            let entry = Entry {
                name: "f.bin".into(),
                kind: EntryKind::File,
                apparent: size,
                disk: size,
            };
            let id = tree.add_children(folder, vec![entry]).next().unwrap();
            let link = HardLink {
                index: 0,
                key,
                apparent: 800,
                disk: 800,
                counted,
            };
            tree.add_link(id, &link);
        };
        add_name(&mut tree, a, true);
        add_name(&mut tree, b, false);
        assert_eq!(tree.node(root).disk, 800);
        assert_eq!(tree.links_counted_outside(a), HashSet::new());
        assert_eq!(tree.links_counted_outside(b), HashSet::from([key]));

        let orphans = tree.clear(a, 0, 0);
        assert_eq!(orphans, [key]);
        assert_eq!(tree.node(root).disk, 0);
        let revived = tree.settle_links(orphans);
        assert_eq!(revived, tree.children(b));
        assert_eq!(tree.node(b).disk, 800);
        assert_eq!(tree.node(root).disk, 800);
        assert_eq!(tree.node(root).files, 1);

        // Moving the last name to the trash takes the size along.
        let orphans = tree.detach(b, SizeMode::Disk);
        assert!(tree.settle_links(orphans).is_empty());
        assert_eq!(tree.node(root).disk, 0);
    }

    #[test]
    fn a_node_takes_at_most_40_bytes() {
        assert!(std::mem::size_of::<Record>() <= 40);
    }

    #[test]
    fn names_are_kept_whole() {
        let mut tree = build(dir("/data", vec![dir("ü ñ", vec![])]), SizeMode::Disk);
        let folder = tree.children(tree.root())[0];
        let entry = |name: &str| Entry {
            name: name.into(),
            kind: EntryKind::File,
            apparent: 1,
            disk: 1,
        };
        let added: Vec<_> = tree
            .add_children(folder, vec![entry(""), entry("€.txt"), entry("a")])
            .collect();
        let names: Vec<_> = added.iter().map(|&id| tree.node(id).name).collect();
        assert_eq!(names, ["", "€.txt", "a"]);
        assert_eq!(tree.path(added[1]), PathBuf::from("/data/ü ñ/€.txt"));
        assert!(tree.children(added[2]).is_empty());
        assert_eq!(tree.node(added[2]).files, 1);
    }

    #[test]
    fn root_cannot_be_detached() {
        let mut tree = sample();
        let before = tree.node(tree.root()).disk;
        tree.detach(tree.root(), SizeMode::Disk);
        assert_eq!(tree.node(tree.root()).disk, before);
        assert_eq!(tree.children(tree.root()).len(), 4);
    }
}

/// Builds trees from a nested description, through the same
/// [`Tree::add_children`] the scan uses.
#[cfg(test)]
pub(crate) mod test_support {
    use super::*;

    /// A file or a folder with its contents. A folder's own size is 0.
    pub struct Sample {
        name: &'static str,
        kind: EntryKind,
        apparent: u64,
        disk: u64,
        children: Vec<Sample>,
    }

    pub fn file(name: &'static str, apparent: u64, disk: u64) -> Sample {
        Sample {
            name,
            kind: EntryKind::File,
            apparent,
            disk,
            children: Vec::new(),
        }
    }

    pub fn dir(name: &'static str, children: Vec<Sample>) -> Sample {
        Sample {
            name,
            kind: EntryKind::Dir,
            apparent: 0,
            disk: 0,
            children,
        }
    }

    fn entry(sample: &Sample) -> Entry {
        Entry {
            name: sample.name.into(),
            kind: sample.kind,
            apparent: sample.apparent,
            disk: sample.disk,
        }
    }

    /// The tree of `root`, rooted at a path equal to its name, sorted by `mode`.
    pub fn build(root: Sample, mode: SizeMode) -> Tree {
        let mut tree = Tree::new(entry(&root), PathBuf::from(root.name));
        let mut pending = vec![(tree.root(), root.children)];
        while let Some((parent, children)) = pending.pop() {
            let ids = tree.add_children(parent, children.iter().map(entry).collect());
            for (id, child) in ids.zip(children) {
                pending.push((id, child.children));
            }
        }
        tree.sort_grown(mode);
        tree
    }
}
