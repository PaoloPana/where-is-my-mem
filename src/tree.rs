//! Arena-backed directory tree built from a finished scan.
//!
//! Nodes live in one `Vec` and refer to each other by [`NodeId`], which keeps
//! the tree compact and lets the UI walk both down (children) and up
//! (parent) without reference counting.

use std::ffi::OsStr;
use std::path::PathBuf;

use crate::scan::{EntryKind, ScanNode};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct NodeId(u32);

impl NodeId {
    fn index(self) -> usize {
        self.0 as usize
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

    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    pub fn node(&self, id: NodeId) -> &Node {
        &self.nodes[id.index()]
    }

    pub fn children(&self, id: NodeId) -> &[NodeId] {
        &self.node(id).children
    }

    pub fn nodes(&self) -> impl Iterator<Item = &Node> {
        self.nodes.iter()
    }

    /// Re-sorts every directory's children by `mode`, largest first, ties by name.
    pub fn sort(&mut self, mode: SizeMode) {
        for i in 0..self.nodes.len() {
            let mut children = std::mem::take(&mut self.nodes[i].children);
            children.sort_by(|&a, &b| {
                let (a, b) = (self.node(a), self.node(b));
                b.size(mode)
                    .cmp(&a.size(mode))
                    .then_with(|| a.name.cmp(&b.name))
            });
            self.nodes[i].children = children;
        }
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
}
