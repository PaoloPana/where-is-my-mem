//! Arena-backed directory tree built from a finished scan.
//!
//! Nodes live in one `Vec` and refer to each other by [`NodeId`], which keeps
//! the tree compact and lets the UI walk both down (children) and up
//! (parent) without reference counting.

use std::collections::HashSet;
use std::ffi::OsStr;
use std::path::PathBuf;

use crate::scan::{EntryKind, ScanNode};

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

#[derive(Debug)]
pub struct Tree {
    nodes: Vec<Node>,
    /// Absolute path of the root node.
    root_path: PathBuf,
}

impl Tree {
    /// Flattens a scan result into an arena and sorts it by `mode`.
    ///
    /// Iterative on purpose: deep directory chains must not overflow the stack.
    pub fn from_scan(root: ScanNode, root_path: PathBuf, mode: SizeMode) -> Self {
        let mut nodes: Vec<Node> = Vec::new();
        let mut stack: Vec<(ScanNode, Option<NodeId>)> = vec![(root, None)];
        while let Some((mut scanned, parent)) = stack.pop() {
            let id = NodeId(u32::try_from(nodes.len()).expect("more than 4 billion entries"));
            let children = std::mem::take(&mut scanned.children);
            nodes.push(Node {
                name: scanned.name.into_boxed_os_str(),
                kind: scanned.kind,
                apparent: scanned.apparent,
                disk: scanned.disk,
                files: scanned.files,
                parent,
                children: Vec::with_capacity(children.len()),
            });
            if let Some(parent) = parent {
                nodes[parent.index()].children.push(id);
            }
            stack.extend(children.into_iter().map(|child| (child, Some(id))));
        }
        let mut tree = Tree { nodes, root_path };
        tree.sort(mode);
        tree
    }

    pub fn root(&self) -> NodeId {
        NodeId(0)
    }

    /// Number of entries the scan found, including detached ones.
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

    fn file(name: &str, apparent: u64, disk: u64) -> ScanNode {
        ScanNode {
            name: name.into(),
            kind: EntryKind::File,
            apparent,
            disk,
            files: 1,
            children: vec![],
        }
    }

    fn dir(name: &str, children: Vec<ScanNode>) -> ScanNode {
        ScanNode {
            name: name.into(),
            kind: EntryKind::Dir,
            apparent: children.iter().map(|c| c.apparent).sum(),
            disk: children.iter().map(|c| c.disk).sum(),
            files: children.iter().map(|c| c.files).sum(),
            children,
        }
    }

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
        Tree::from_scan(scan, PathBuf::from("/data"), SizeMode::Apparent)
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
        let mut tree = Tree::from_scan(scan, PathBuf::from("/data"), SizeMode::Disk);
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
    fn root_cannot_be_detached() {
        let mut tree = sample();
        let before = tree.node(tree.root()).disk;
        tree.detach(tree.root(), SizeMode::Disk);
        assert_eq!(tree.node(tree.root()).disk, before);
        assert_eq!(tree.children(tree.root()).len(), 4);
    }
}
