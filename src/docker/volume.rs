//! Volumes, read from `docker system df --verbose`: the only CLI command
//! that measures them.

use super::{Container, Row, field, list_containers, parse_human_size, run, short_id};
use crate::i18n::tr;

#[derive(Debug, Clone, Default)]
pub struct Volume {
    pub name: String,
    pub driver: String,
    pub mountpoint: String,
    /// `key=value` pairs, comma separated, as Docker prints them.
    pub labels: String,
    /// Rounded by Docker to a few digits; `None` when it cannot measure the
    /// volume, as with most non-local drivers.
    pub size: Option<u64>,
    /// Containers that mount it, running ones first.
    pub containers: Vec<Container>,
}

/// Whether removing containers or pruning would free the volume.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VolumeStatus {
    /// A running container mounts it.
    InUse,
    /// Only stopped containers mount it.
    Stopped,
    /// No container mounts it.
    Unused,
}

impl VolumeStatus {
    pub const ALL: [VolumeStatus; 3] = [
        VolumeStatus::InUse,
        VolumeStatus::Stopped,
        VolumeStatus::Unused,
    ];

    pub fn label(self) -> &'static str {
        match self {
            VolumeStatus::InUse => tr!("in use"),
            VolumeStatus::Stopped => tr!("stopped"),
            VolumeStatus::Unused => tr!("unused"),
        }
    }
}

impl Volume {
    /// Volumes created without a name get a 64-digit hex one, and
    /// `docker volume prune` removes them without `--all`.
    pub fn is_anonymous(&self) -> bool {
        is_anonymous_name(&self.name)
    }

    /// The name, shortened to 12 digits for anonymous volumes.
    pub fn label(&self) -> &str {
        if self.is_anonymous() {
            short_id(&self.name)
        } else {
            &self.name
        }
    }

    /// Why the volume cannot be removed, if it cannot: Docker refuses while
    /// any container mounts it, even a stopped one.
    pub fn removal_blocker(&self) -> Option<String> {
        (!self.containers.is_empty()).then(|| {
            tr!(
                "mounted by {}; remove those containers first",
                list_containers(&self.containers)
            )
        })
    }

    pub fn status(&self) -> VolumeStatus {
        if self.containers.iter().any(Container::is_active) {
            VolumeStatus::InUse
        } else if !self.containers.is_empty() {
            VolumeStatus::Stopped
        } else {
            VolumeStatus::Unused
        }
    }

    pub fn explanation(&self) -> &'static str {
        match (self.status(), self.is_anonymous()) {
            (VolumeStatus::InUse, _) => tr!("Mounted by a running container."),
            (VolumeStatus::Stopped, _) => {
                tr!("Only stopped containers mount it; removing them does not remove the volume.")
            }
            (VolumeStatus::Unused, true) => {
                tr!("Anonymous and unused: `docker volume prune` would remove it.")
            }
            (VolumeStatus::Unused, false) => {
                tr!("Named and unused: `docker volume prune --all` would remove it.")
            }
        }
    }
}

/// Whether `name` is one Docker generated for an anonymous volume: 64 hex digits.
pub fn is_anonymous_name(name: &str) -> bool {
    name.len() == 64 && name.chars().all(|c| c.is_ascii_hexdigit())
}

/// Deletes the volume called `name` and the data in it. Blocking: call it
/// off the UI thread.
///
/// Without `--force`, Docker refuses if a container started using it since
/// it was listed.
pub fn remove_volume(name: &str) -> Result<(), String> {
    run(&["volume", "rm", name]).map(|_| ())
}

/// Volumes from `docker system df --verbose`, largest first, with the
/// containers that mount them.
pub(super) fn from_rows(rows: Vec<Row>, containers: &[Container]) -> Vec<Volume> {
    let mut volumes: Vec<Volume> = rows
        .iter()
        .map(|row| {
            let name = field(row, "Name");
            let mut users: Vec<Container> = containers
                .iter()
                .filter(|c| c.volumes().any(|v| v == name))
                .cloned()
                .collect();
            users.sort_by(|a, b| {
                b.is_active()
                    .cmp(&a.is_active())
                    .then_with(|| a.name.cmp(&b.name))
            });
            Volume {
                driver: field(row, "Driver"),
                mountpoint: field(row, "Mountpoint"),
                labels: field(row, "Labels"),
                size: parse_human_size(&field(row, "Size")),
                containers: users,
                name,
            }
        })
        .collect();
    volumes.sort_by(|a, b| b.size.cmp(&a.size).then_with(|| a.name.cmp(&b.name)));
    volumes
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::docker::Mount;

    const ANONYMOUS: &str = "dd0c566d2b51bd3dbd6037ebc11c9dcbb4160e5b0799c01017c4fc50f7d26a33";

    fn rows() -> Vec<Row> {
        serde_json::from_str(&format!(
            r#"[
                {{"Driver": "local", "Labels": "", "Links": "1", "Mountpoint": "/v/appdata/_data", "Name": "appdata", "Size": "15MB"}},
                {{"Driver": "local", "Labels": "", "Links": "1", "Mountpoint": "/v/anon/_data", "Name": "{ANONYMOUS}", "Size": "0B"}},
                {{"Driver": "local", "Labels": "com.docker.compose.project=shop", "Links": "0", "Mountpoint": "/v/orphan/_data", "Name": "orphan", "Size": "3MB"}},
                {{"Driver": "nfs", "Labels": "", "Links": "0", "Mountpoint": "", "Name": "remote", "Size": "N/A"}}
            ]"#
        ))
        .unwrap()
    }

    fn container(name: &str, state: &str, volumes: &[&str]) -> Container {
        Container {
            name: name.into(),
            state: state.into(),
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

    #[test]
    fn reads_volumes_largest_first_with_their_containers() {
        let containers = [
            container("withvol", "created", &[ANONYMOUS, "appdata"]),
            container("db", "running", &["appdata"]),
        ];
        let volumes = from_rows(rows(), &containers);
        let names: Vec<_> = volumes.iter().map(|v| v.name.as_str()).collect();
        assert_eq!(names, ["appdata", "orphan", ANONYMOUS, "remote"]);

        let appdata = &volumes[0];
        assert_eq!(appdata.size, Some(15_000_000));
        let users: Vec<_> = appdata.containers.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(users, ["db", "withvol"], "running containers come first");
        assert_eq!(appdata.status(), VolumeStatus::InUse);

        assert_eq!(volumes[1].labels, "com.docker.compose.project=shop");
        assert_eq!(volumes[2].status(), VolumeStatus::Stopped);
        assert_eq!(volumes[3].size, None);
        assert_eq!(volumes[3].status(), VolumeStatus::Unused);
    }

    #[test]
    fn only_unmounted_volumes_can_be_removed() {
        let containers = [container("withvol", "created", &[ANONYMOUS, "appdata"])];
        let volumes = from_rows(rows(), &containers);
        let appdata = volumes.iter().find(|v| v.name == "appdata").unwrap();
        assert_eq!(
            appdata.removal_blocker().as_deref(),
            Some("mounted by withvol (created); remove those containers first")
        );
        let orphan = volumes.iter().find(|v| v.name == "orphan").unwrap();
        assert_eq!(orphan.removal_blocker(), None);
        assert_eq!(orphan.label(), "orphan");
        let anonymous = volumes.iter().find(|v| v.name == ANONYMOUS).unwrap();
        assert_eq!(anonymous.label(), "dd0c566d2b51");
    }

    #[test]
    fn anonymous_volumes_are_pruned_by_default() {
        let volumes = from_rows(rows(), &[]);
        let anonymous = volumes.iter().find(|v| v.name == ANONYMOUS).unwrap();
        assert!(anonymous.is_anonymous());
        assert!(anonymous.explanation().contains("`docker volume prune`"));
        let named = volumes.iter().find(|v| v.name == "orphan").unwrap();
        assert!(!named.is_anonymous());
        assert!(named.explanation().contains("--all"));
    }
}
