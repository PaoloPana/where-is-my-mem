//! Arena-backed directory tree, grown while the scan runs.
//!
//! Nodes live in one `Vec` and refer to each other by [`NodeId`], which keeps
//! the tree compact and lets the UI walk both down (children) and up
//! (parent) without reference counting. Nodes are only ever appended, so a
//! `NodeId` keeps naming the same entry while the tree grows.

use std::collections::HashSet;
use std::ffi::OsStr;
use std::path::PathBuf;

use crate::scan::{Entry, EntryKind};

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
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SizeMode {
    /// Space actually allocated on disk, like `du`.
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
            SizeMode::Disk => "disk usage",
            SizeMode::Apparent => "apparent size",
        }
    }
}

#[derive(Debug)]
pub struct Node {
    pub name: Box<OsStr>,
    pub kind: EntryKind,
    pub apparent: u64,
    pub disk: u64,
    pub files: u64,
    pub parent: Option<NodeId>,
    /// Sorted by size (current [`SizeMode`]), largest first.
    pub children: Vec<NodeId>,
}

impl Node {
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

impl Node {
    fn new(entry: Entry, parent: Option<NodeId>) -> Self {
        Node {
            name: entry.name.into_boxed_os_str(),
            kind: entry.kind,
            apparent: entry.apparent,
            disk: entry.disk,
            files: u64::from(entry.kind != EntryKind::Dir),
            parent,
            children: Vec::new(),
        }
    }
}

#[derive(Debug)]
pub struct Tree {
    nodes: Vec<Node>,
    /// Absolute path of the root node.
    root_path: PathBuf,
    /// Folders whose contents changed since the last sort: their children
    /// may be out of order. Always holds every folder above one it holds.
    grown: HashSet<NodeId>,
}

impl Tree {
    /// A tree holding only `root`, the entry found at `root_path`.
    pub fn new(root: Entry, root_path: PathBuf) -> Self {
        Tree {
            nodes: vec![Node::new(root, None)],
            root_path,
            grown: HashSet::new(),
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
        for entry in entries {
            let node = Node::new(entry, Some(parent));
            apparent += node.apparent;
            disk += node.disk;
            files += node.files;
            self.nodes.push(node);
        }
        let end = u32::try_from(self.nodes.len()).expect("more than 4 billion entries");
        let added = (first as u32..end).map(NodeId);
        self.nodes[parent.index()].children.extend(added.clone());

        let mut ancestor = Some(parent);
        while let Some(current) = ancestor {
            let node = &mut self.nodes[current.index()];
            node.apparent += apparent;
            node.disk += disk;
            node.files += files;
            self.grown.insert(current);
            ancestor = node.parent;
        }
        added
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

    pub fn node(&self, id: NodeId) -> &Node {
        &self.nodes[id.index()]
    }

    pub fn children(&self, id: NodeId) -> &[NodeId] {
        &self.node(id).children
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
        let mut children = std::mem::take(&mut self.nodes[id.index()].children);
        children.sort_by(|&a, &b| {
            let (a, b) = (self.node(a), self.node(b));
            b.size(mode)
                .cmp(&a.size(mode))
                .then_with(|| a.name.cmp(&b.name))
        });
        self.nodes[id.index()].children = children;
    }

    /// Removes `id` and its subtree from the tree, e.g. after it was moved to
    /// the trash: its sizes are subtracted from every ancestor and the
    /// ancestors are re-sorted among their siblings.
    ///
    /// The nodes stay in the arena but are no longer reachable from the
    /// root. The root itself cannot be detached.
    pub fn detach(&mut self, id: NodeId, mode: SizeMode) {
        let Some(parent) = self.node(id).parent else {
            return;
        };
        let (apparent, disk, files) = {
            let node = self.node(id);
            (node.apparent, node.disk, node.files)
        };
        self.nodes[parent.index()].children.retain(|&c| c != id);

        let mut ancestor = Some(parent);
        while let Some(current) = ancestor {
            let node = &mut self.nodes[current.index()];
            node.apparent = node.apparent.saturating_sub(apparent);
            node.disk = node.disk.saturating_sub(disk);
            node.files = node.files.saturating_sub(files);
            ancestor = node.parent;
            if let Some(grandparent) = ancestor {
                self.sort_children(grandparent, mode);
            }
        }
    }

    /// Whether `id` is still reachable from the root, i.e. neither it nor
    /// a folder above it was detached.
    pub fn is_attached(&self, id: NodeId) -> bool {
        let mut current = id;
        while let Some(parent) = self.node(current).parent {
            if !self.children(parent).contains(&current) {
                return false;
            }
            current = parent;
        }
        current == self.root()
    }

    /// Whether a folder above `id` is in `set`.
    pub fn has_ancestor_in(&self, id: NodeId, set: &HashSet<NodeId>) -> bool {
        let mut current = id;
        while let Some(parent) = self.node(current).parent {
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
        while let Some(parent) = self.node(current).parent {
            names.push(&*self.node(current).name);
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
