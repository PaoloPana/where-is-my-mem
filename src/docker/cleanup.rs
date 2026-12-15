//! Bulk cleanup: every stopped container, unused image and unattached
//! volume at once, like `docker system prune`, but removing exactly the
//! entries that were shown, one by one and without `--force`.

use std::collections::HashSet;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::{Container, Image, Snapshot, Volume, remove_container, remove_image, remove_volume};
use crate::i18n::{plural, tr, tr_key};

/// What the cleanup can remove, in the order offered to the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CleanupOption {
    Images,
    Containers,
    Volumes,
}

impl CleanupOption {
    pub const ALL: [CleanupOption; 3] = [
        CleanupOption::Images,
        CleanupOption::Containers,
        CleanupOption::Volumes,
    ];

    pub fn label(self) -> &'static str {
        match self {
            CleanupOption::Images => tr!("All unused images"),
            CleanupOption::Containers => tr!("All stopped containers"),
            CleanupOption::Volumes => tr!("All volumes no container uses"),
        }
    }
}

/// Which options are ticked.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Selection {
    pub images: bool,
    pub containers: bool,
    pub volumes: bool,
}

impl Selection {
    pub fn get(self, option: CleanupOption) -> bool {
        match option {
            CleanupOption::Images => self.images,
            CleanupOption::Containers => self.containers,
            CleanupOption::Volumes => self.volumes,
        }
    }

    pub fn with(mut self, option: CleanupOption, on: bool) -> Self {
        match option {
            CleanupOption::Images => self.images = on,
            CleanupOption::Containers => self.containers = on,
            CleanupOption::Volumes => self.volumes = on,
        }
        self
    }

    pub fn toggled(self, option: CleanupOption) -> Self {
        self.with(option, !self.get(option))
    }
}

/// The entries a cleanup would remove, in the order it removes them.
#[derive(Debug, Clone, Default)]
pub struct CleanupPlan {
    pub containers: Vec<Container>,
    pub images: Vec<Image>,
    pub volumes: Vec<Volume>,
}

impl CleanupPlan {
    /// What `selection` removes from `snapshot`. Removing the stopped
    /// containers first also frees the images and volumes that only they
    /// used, so those are included when containers are selected.
    pub fn new(snapshot: &Snapshot, selection: Selection) -> Self {
        let freed =
            |users: &[Container]| users.iter().all(|c| selection.containers && !c.is_active());
        CleanupPlan {
            containers: if selection.containers {
                snapshot
                    .containers
                    .iter()
                    .filter(|c| !c.is_active())
                    .cloned()
                    .collect()
            } else {
                Vec::new()
            },
            images: if selection.images {
                snapshot
                    .images
                    .iter()
                    .filter(|i| freed(&i.containers))
                    .cloned()
                    .collect()
            } else {
                Vec::new()
            },
            volumes: if selection.volumes {
                snapshot
                    .volumes
                    .iter()
                    .filter(|v| freed(&v.containers))
                    .cloned()
                    .collect()
            } else {
                Vec::new()
            },
        }
    }

    pub fn len(&self) -> usize {
        self.containers.len() + self.images.len() + self.volumes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// How many entries of `option` go, and their size in bytes: images'
    /// sizes include shared layers, volumes' are Docker's rounded figures.
    pub fn count_and_size(&self, option: CleanupOption) -> (usize, u64) {
        match option {
            CleanupOption::Images => (self.images.len(), self.images.iter().map(|i| i.size).sum()),
            CleanupOption::Containers => (
                self.containers.len(),
                self.containers.iter().map(|c| c.size_rw).sum(),
            ),
            CleanupOption::Volumes => (
                self.volumes.len(),
                self.volumes.iter().filter_map(|v| v.size).sum(),
            ),
        }
    }
}

/// What a cleanup removed, and what Docker refused.
#[derive(Debug, Default)]
pub struct CleanupReport {
    pub containers: HashSet<String>,
    pub images: HashSet<String>,
    pub volumes: HashSet<String>,
    /// `name: reason`, in the order they happened.
    pub failures: Vec<String>,
}

impl CleanupReport {
    fn fail(&mut self, label: &str, error: &str) {
        let reason = error.lines().next().unwrap_or_default();
        self.failures.push(format!("{label}: {reason}"));
    }

    /// "Removed 3 containers, 5 images and 1 volume", plus the first failure.
    pub fn summary(&self) -> String {
        let parts: Vec<String> = [
            (
                self.containers.len(),
                tr_key!("{} container"),
                tr_key!("{} containers"),
            ),
            (self.images.len(), tr_key!("{} image"), tr_key!("{} images")),
            (
                self.volumes.len(),
                tr_key!("{} volume"),
                tr_key!("{} volumes"),
            ),
        ]
        .into_iter()
        .filter(|&(n, _, _)| n > 0)
        .map(|(n, one, many)| plural(n as u64, one, many))
        .collect();
        // Volumes alone are "deleted", as everywhere else, since their data goes.
        let only_volumes = self.containers.is_empty() && self.images.is_empty();
        let list = match parts.as_slice() {
            [] => String::new(),
            [only] => only.clone(),
            [rest @ .., last] => tr!("{} and {}", rest.join(", "), last),
        };
        let removed = if parts.is_empty() {
            tr!("Removed nothing").to_owned()
        } else if only_volumes {
            tr!("Deleted {}", list)
        } else {
            tr!("Removed {}", list)
        };
        match self.failures.as_slice() {
            [] => removed,
            [first] => tr!("{}; 1 failed: {}", removed, first),
            [first, ..] => tr!(
                "{}; {} failed, first: {}",
                removed,
                self.failures.len(),
                first
            ),
        }
    }
}

/// Removes everything in `plan`: containers first, since they hold images
/// and volumes. Counts each entry in `progress` once it is done. Blocking:
/// call it off the UI thread.
pub fn run_cleanup(plan: &CleanupPlan, progress: &AtomicUsize) -> CleanupReport {
    let mut report = CleanupReport::default();
    for container in &plan.containers {
        match remove_container(&container.id) {
            Ok(()) => {
                report.containers.insert(container.id.clone());
            }
            Err(e) => report.fail(&container.name, &e),
        }
        progress.fetch_add(1, Ordering::Relaxed);
    }
    for image in &plan.images {
        match remove_image(&image.id) {
            Ok(()) => {
                report.images.insert(image.id.clone());
            }
            Err(e) => report.fail(image.label(), &e),
        }
        progress.fetch_add(1, Ordering::Relaxed);
    }
    for volume in &plan.volumes {
        match remove_volume(&volume.name) {
            Ok(()) => {
                report.volumes.insert(volume.name.clone());
            }
            Err(e) => report.fail(volume.label(), &e),
        }
        progress.fetch_add(1, Ordering::Relaxed);
    }
    report
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::docker::Mount;

    fn container(id: &str, state: &str, volumes: &[&str]) -> Container {
        Container {
            id: id.into(),
            name: id.into(),
            state: state.into(),
            size_rw: 1000,
            mounts: volumes
                .iter()
                .map(|v| Mount {
                    kind: "volume".into(),
                    name: Some((*v).into()),
                    ..Mount::default()
                })
                .collect(),
            ..Container::default()
        }
    }

    fn image(id: &str, users: Vec<Container>) -> Image {
        Image {
            id: id.into(),
            tags: vec![format!("{id}:latest")],
            created: None,
            size: 1_000_000,
            containers: users,
        }
    }

    fn volume(name: &str, users: Vec<Container>) -> Volume {
        Volume {
            name: name.into(),
            size: Some(5_000),
            containers: users,
            ..Volume::default()
        }
    }

    /// `api` runs on `web` and mounts `db`; `old` is stopped, on `tool`,
    /// mounting `cache`; `orphan` and `lonely` are used by nobody.
    fn snapshot() -> Snapshot {
        let api = container("api", "running", &["db"]);
        let old = container("old", "exited", &["cache"]);
        Snapshot {
            containers: vec![api.clone(), old.clone()],
            images: vec![
                image("web", vec![api.clone()]),
                image("tool", vec![old.clone()]),
                image("lonely", vec![]),
            ],
            volumes: vec![
                volume("db", vec![api]),
                volume("cache", vec![old]),
                volume("orphan", vec![]),
            ],
            ..Snapshot::default()
        }
    }

    fn ids(plan: &CleanupPlan) -> (Vec<&str>, Vec<&str>, Vec<&str>) {
        (
            plan.containers.iter().map(|c| c.id.as_str()).collect(),
            plan.images.iter().map(|i| i.id.as_str()).collect(),
            plan.volumes.iter().map(|v| v.name.as_str()).collect(),
        )
    }

    #[test]
    fn nothing_selected_removes_nothing() {
        let plan = CleanupPlan::new(&snapshot(), Selection::default());
        assert!(plan.is_empty());
    }

    #[test]
    fn unused_only_without_the_containers() {
        let selection = Selection {
            images: true,
            volumes: true,
            ..Selection::default()
        };
        let plan = CleanupPlan::new(&snapshot(), selection);
        assert_eq!(ids(&plan), (vec![], vec!["lonely"], vec!["orphan"]));
    }

    #[test]
    fn stopped_containers_free_their_images_and_volumes() {
        let selection = Selection {
            images: true,
            containers: true,
            volumes: true,
        };
        let plan = CleanupPlan::new(&snapshot(), selection);
        // The running `api` keeps `web` and `db`.
        assert_eq!(
            ids(&plan),
            (vec!["old"], vec!["tool", "lonely"], vec!["cache", "orphan"])
        );
        assert_eq!(plan.len(), 5);
        assert_eq!(plan.count_and_size(CleanupOption::Images), (2, 2_000_000));
        assert_eq!(plan.count_and_size(CleanupOption::Containers), (1, 1000));
        assert_eq!(plan.count_and_size(CleanupOption::Volumes), (2, 10_000));
    }

    #[test]
    fn selection_toggles() {
        let selection = Selection::default().toggled(CleanupOption::Volumes);
        assert!(selection.get(CleanupOption::Volumes));
        assert!(!selection.toggled(CleanupOption::Volumes).volumes);
        assert!(selection.with(CleanupOption::Images, true).images);
    }

    #[test]
    fn summaries() {
        let mut report = CleanupReport::default();
        assert_eq!(report.summary(), "Removed nothing");
        report.volumes.extend(["v1".to_owned(), "v2".to_owned()]);
        assert_eq!(report.summary(), "Deleted 2 volumes");
        report.volumes.clear();
        report.containers.insert("a".into());
        assert_eq!(report.summary(), "Removed 1 container");
        report.images.extend(["x".to_owned(), "y".to_owned()]);
        report.volumes.insert("v".into());
        assert_eq!(
            report.summary(),
            "Removed 1 container, 2 images and 1 volume"
        );
        report.fail("cache", "volume is in use\nmore");
        assert_eq!(
            report.summary(),
            "Removed 1 container, 2 images and 1 volume; 1 failed: cache: volume is in use"
        );
        report.fail("web:latest", "conflict");
        assert!(
            report
                .summary()
                .ends_with("; 2 failed, first: cache: volume is in use")
        );
    }
}
