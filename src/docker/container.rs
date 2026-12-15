//! Containers, read with `docker container inspect --size`.

use serde::Deserialize;

use super::{inspect, real_time, run, unique_lines};
use crate::i18n::tr;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Container {
    pub id: String,
    pub name: String,
    /// The image as named when the container was created, e.g. `nginx:latest`.
    pub image: String,
    /// ID of that image.
    pub image_id: String,
    /// Docker's state: `running`, `exited`, `created`, `paused`, …
    pub state: String,
    pub exit_code: i64,
    /// RFC 3339 timestamps; `None` for events that never happened.
    pub created: Option<String>,
    pub started: Option<String>,
    pub finished: Option<String>,
    /// Files the container added or changed: its writable layer.
    pub size_rw: u64,
    /// The writable layer plus the image below it.
    pub size_root_fs: u64,
    pub mounts: Vec<Mount>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Mount {
    /// `volume`, `bind`, `tmpfs`, …
    pub kind: String,
    /// The volume's name, for volume mounts.
    pub name: Option<String>,
    /// Where the data lives on the host.
    pub source: String,
    /// Where it appears inside the container.
    pub destination: String,
}

/// A state Docker gives a container, in the language in use; an unknown
/// one as Docker says it.
pub fn state_label(state: &str) -> &str {
    match state {
        "running" => tr!("running"),
        "paused" => tr!("paused"),
        "restarting" => tr!("restarting"),
        "exited" => tr!("exited"),
        "created" => tr!("created"),
        "dead" => tr!("dead"),
        "removing" => tr!("removing"),
        "unknown" => tr!("unknown"),
        other => other,
    }
}

impl Container {
    /// Running, paused or restarting: the container still holds its image
    /// and its volumes.
    pub fn is_active(&self) -> bool {
        matches!(self.state.as_str(), "running" | "paused" | "restarting")
    }

    /// Why the container cannot be removed, if it cannot: without `--force`,
    /// Docker refuses to remove one that is running.
    pub fn removal_blocker(&self) -> Option<String> {
        self.is_active()
            .then(|| tr!("it is {}; stop it first", state_label(&self.state)))
    }

    /// Names of the volumes the container mounts.
    pub fn volumes(&self) -> impl Iterator<Item = &str> {
        self.mounts
            .iter()
            .filter(|m| m.kind == "volume")
            .filter_map(|m| m.name.as_deref())
    }
}

/// Removes the container with ID `id`, and the files in its writable layer.
/// Blocking: call it off the UI thread.
///
/// Without `--force`, Docker refuses if it has started since it was listed;
/// without `--volumes`, its volumes stay.
pub fn remove_container(id: &str) -> Result<(), String> {
    run(&["container", "rm", id]).map(|_| ())
}

/// All containers, running or not, largest writable layer first.
pub(super) fn list() -> Result<Vec<Container>, String> {
    let ids = unique_lines(&run(&[
        "container",
        "ls",
        "--all",
        "--quiet",
        "--no-trunc",
    ])?);
    // `--size` adds the writable layer and total sizes, in bytes.
    let mut containers: Vec<Container> =
        inspect::<ContainerInspect>("container", &["--size"], &ids)?
            .into_iter()
            .map(Container::from)
            .collect();
    containers.sort_by(|a, b| b.size_rw.cmp(&a.size_rw).then_with(|| a.name.cmp(&b.name)));
    Ok(containers)
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct ContainerInspect {
    #[serde(default)]
    id: String,
    #[serde(default)]
    name: String,
    /// ID of the image the container was created from.
    #[serde(default)]
    image: String,
    created: Option<String>,
    state: Option<StateInspect>,
    config: Option<ConfigInspect>,
    mounts: Option<Vec<MountInspect>>,
    size_rw: Option<i64>,
    size_root_fs: Option<i64>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct StateInspect {
    #[serde(default)]
    status: String,
    exit_code: Option<i64>,
    started_at: Option<String>,
    finished_at: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct ConfigInspect {
    #[serde(default)]
    image: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct MountInspect {
    #[serde(rename = "Type", default)]
    kind: String,
    name: Option<String>,
    #[serde(default)]
    source: String,
    #[serde(default)]
    destination: String,
}

impl From<ContainerInspect> for Container {
    fn from(raw: ContainerInspect) -> Self {
        let state = raw.state;
        let bytes = |size: Option<i64>| size.unwrap_or(0).max(0) as u64;
        Container {
            id: raw.id,
            name: raw.name.trim_start_matches('/').to_owned(),
            image: raw.config.map(|c| c.image).unwrap_or_default(),
            image_id: raw.image,
            state: state
                .as_ref()
                .map_or_else(|| "unknown".to_owned(), |s| s.status.clone()),
            exit_code: state.as_ref().and_then(|s| s.exit_code).unwrap_or(0),
            created: real_time(raw.created),
            started: real_time(state.as_ref().and_then(|s| s.started_at.clone())),
            finished: real_time(state.and_then(|s| s.finished_at)),
            size_rw: bytes(raw.size_rw),
            size_root_fs: bytes(raw.size_root_fs),
            mounts: raw
                .mounts
                .unwrap_or_default()
                .into_iter()
                .map(|m| Mount {
                    kind: m.kind,
                    name: m.name,
                    source: m.source,
                    destination: m.destination,
                })
                .collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Trimmed-down `docker container inspect --size` output (Docker 29).
    const CONTAINERS: &str = r#"[
        {
            "Id": "66636a70998ccf16cf19550c6d3be258d589a69f7f3d6791a9813520fb5ce5d9",
            "Created": "2026-11-28T08:45:40.89060019Z",
            "Name": "/withvol",
            "Image": "sha256:3dca4c7852546db625b621957b9f1d01f70251dcf65dc8745baf587001bb90bc",
            "State": {
                "Status": "created", "Running": false, "ExitCode": 0,
                "StartedAt": "0001-01-01T00:00:00Z", "FinishedAt": "0001-01-01T00:00:00Z"
            },
            "Mounts": [
                {"Type": "volume", "Name": "dd0c566d2b51bd3dbd6037ebc11c9dcb", "Source": "/var/lib/docker/volumes/dd0c/_data", "Destination": "/cache"},
                {"Type": "volume", "Name": "appdata", "Source": "/var/lib/docker/volumes/appdata/_data", "Destination": "/data"},
                {"Type": "bind", "Source": "/home/me/src", "Destination": "/src"}
            ],
            "Config": {"Image": "cache:build"},
            "SizeRw": 1048576,
            "SizeRootFs": 9881053
        },
        {
            "Id": "e6353cd4e571f1670f6a4283929244958c63af26b38e1d1d20d3f987cb39f4ed",
            "Name": "/api",
            "Image": "sha256:c4a42186154f96227e1ce81579be293a3f5f6ca303b8a1cf4941a66469522604",
            "State": {"Status": "exited", "ExitCode": 2, "StartedAt": "2026-11-28T08:29:48Z", "FinishedAt": "2026-11-28T08:30:46Z"},
            "Mounts": [],
            "Config": {"Image": "webapp:latest"}
        }
    ]"#;

    fn containers() -> Vec<Container> {
        let raw: Vec<ContainerInspect> = serde_json::from_str(CONTAINERS).unwrap();
        raw.into_iter().map(Container::from).collect()
    }

    #[test]
    fn parses_container_inspect() {
        let containers = containers();
        let withvol = &containers[0];
        assert_eq!(withvol.name, "withvol");
        assert!(withvol.id.starts_with("66636a70998c"));
        assert_eq!(withvol.image, "cache:build");
        assert!(withvol.image_id.starts_with("sha256:3dca4c78"));
        assert_eq!(withvol.state, "created");
        assert_eq!(withvol.started, None, "never started");
        assert_eq!(withvol.size_rw, 1_048_576);
        assert_eq!(withvol.size_root_fs, 9_881_053);
        assert_eq!(withvol.mounts.len(), 3);
        assert_eq!(withvol.mounts[2].kind, "bind");
        assert_eq!(
            withvol.volumes().collect::<Vec<_>>(),
            ["dd0c566d2b51bd3dbd6037ebc11c9dcb", "appdata"]
        );

        let api = &containers[1];
        assert_eq!(api.exit_code, 2);
        assert_eq!(api.finished.as_deref(), Some("2026-11-28T08:30:46Z"));
        assert_eq!(api.size_rw, 0, "inspected without --size");
        assert_eq!(api.created, None);
    }

    #[test]
    fn only_stopped_containers_can_be_removed() {
        let with = |state: &str| Container {
            state: state.into(),
            ..Container::default()
        };
        assert_eq!(
            with("running").removal_blocker().as_deref(),
            Some("it is running; stop it first")
        );
        assert!(with("paused").removal_blocker().is_some());
        assert_eq!(with("exited").removal_blocker(), None);
        assert_eq!(with("created").removal_blocker(), None);
    }

    #[test]
    fn active_states() {
        let with = |state: &str| Container {
            state: state.into(),
            ..Container::default()
        };
        for state in ["running", "paused", "restarting"] {
            assert!(with(state).is_active(), "{state}");
        }
        for state in ["exited", "created", "dead"] {
            assert!(!with(state).is_active(), "{state}");
        }
    }
}
