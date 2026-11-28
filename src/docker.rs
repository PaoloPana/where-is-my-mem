//! Docker images, read through the `docker` command-line client.
//!
//! Going through the CLI rather than the Engine API means that whatever the
//! user's `docker` already works with (contexts, rootless mode, Docker
//! Desktop, remote hosts) works here too, and errors read the same.
//!
//! `docker image ls` only prints rounded, human-readable sizes, so the
//! images are listed by ID and then read with `docker image inspect`, which
//! reports sizes in bytes. Containers are inspected the same way to learn
//! which image each one uses and whether it is running.

use std::collections::{HashMap, HashSet};
use std::env;
use std::process::{Command, Stdio};

use serde::Deserialize;
use serde::de::DeserializeOwned;

/// IDs passed to a single `docker inspect`, to stay well below command-line
/// length limits (about 32k characters on Windows).
const INSPECT_BATCH: usize = 100;

#[derive(Debug, Clone, Default)]
pub struct Snapshot {
    /// Largest first.
    pub images: Vec<Image>,
    /// Docker's own totals for images, if `docker system df` worked.
    pub usage: Option<Usage>,
}

#[derive(Debug, Clone)]
pub struct Image {
    /// Full ID, usually `sha256:…`.
    pub id: String,
    /// `repository:tag` names; empty for untagged images.
    pub tags: Vec<String>,
    /// Creation time as reported by Docker (RFC 3339).
    pub created: Option<String>,
    pub size: u64,
    /// Containers created from this image, running ones first.
    pub containers: Vec<Container>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Container {
    pub name: String,
    /// Docker's state: `running`, `exited`, `created`, `paused`, …
    pub state: String,
}

impl Container {
    /// Running, paused or restarting: the container still holds its image.
    pub fn is_active(&self) -> bool {
        matches!(self.state.as_str(), "running" | "paused" | "restarting")
    }
}

/// What the image is used for, from the point of view of cleaning up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageStatus {
    /// A running container uses it.
    InUse,
    /// Only stopped containers use it.
    Stopped,
    /// Tagged and not used by any container: `docker image prune -a` removes it.
    Unused,
    /// Untagged and not used by any container: `docker image prune` removes it.
    Dangling,
}

impl ImageStatus {
    pub fn label(self) -> &'static str {
        match self {
            ImageStatus::InUse => "in use",
            ImageStatus::Stopped => "stopped",
            ImageStatus::Unused => "unused",
            ImageStatus::Dangling => "dangling",
        }
    }

    pub fn explanation(self) -> &'static str {
        match self {
            ImageStatus::InUse => "Used by a running container.",
            ImageStatus::Stopped => {
                "Only stopped containers use it: remove them before removing the image."
            }
            ImageStatus::Unused => "No container uses it: `docker image prune -a` would remove it.",
            ImageStatus::Dangling => "Untagged and unused: `docker image prune` would remove it.",
        }
    }
}

impl Image {
    /// The first 12 hex digits of the ID, as `docker image ls` shows them.
    pub fn short_id(&self) -> &str {
        let hex = self.id.strip_prefix("sha256:").unwrap_or(&self.id);
        hex.get(..12).unwrap_or(hex)
    }

    /// Main name to display: the first tag, or `<none>`.
    pub fn name(&self) -> &str {
        self.tags.first().map_or("<none>", String::as_str)
    }

    pub fn active_containers(&self) -> usize {
        self.containers.iter().filter(|c| c.is_active()).count()
    }

    pub fn status(&self) -> ImageStatus {
        if self.active_containers() > 0 {
            ImageStatus::InUse
        } else if !self.containers.is_empty() {
            ImageStatus::Stopped
        } else if self.tags.is_empty() {
            ImageStatus::Dangling
        } else {
            ImageStatus::Unused
        }
    }

    /// The first tag, or the short ID for an untagged image: enough to
    /// recognise it in a message.
    pub fn label(&self) -> &str {
        self.tags
            .first()
            .map_or_else(|| self.short_id(), String::as_str)
    }

    /// Why the image cannot be removed, if it cannot: Docker refuses while
    /// containers use it, and removing containers could lose their data.
    pub fn removal_blocker(&self) -> Option<String> {
        const SHOWN: usize = 3;
        if self.containers.is_empty() {
            return None;
        }
        let mut list = self
            .containers
            .iter()
            .take(SHOWN)
            .map(|c| format!("{} ({})", c.name, c.state))
            .collect::<Vec<_>>()
            .join(", ");
        let more = self.containers.len().saturating_sub(SHOWN);
        if more > 0 {
            list.push_str(&format!(" and {more} more"));
        }
        Some(format!("used by {list}; remove those containers first"))
    }
}

/// Image totals from `docker system df`, kept as Docker formats them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Usage {
    pub total: String,
    pub active: String,
    /// Space used by all images, shared layers counted once.
    pub size: String,
    /// Space freed by removing every image no container uses.
    pub reclaimable: String,
}

/// Whether a `docker` executable is on the `PATH`.
pub fn is_installed() -> bool {
    let Some(path) = env::var_os("PATH") else {
        return false;
    };
    let names: &[&str] = if cfg!(windows) {
        &["docker.exe", "docker.cmd", "docker.bat"]
    } else {
        &["docker"]
    };
    env::split_paths(&path).any(|dir| names.iter().any(|name| dir.join(name).is_file()))
}

/// Reads images and containers from Docker. Blocking: call it off the UI thread.
pub fn load() -> Result<Snapshot, String> {
    // Docker 29 hides dangling images unless `--all` is given, which would
    // also list the legacy builder's intermediate images: ask for both
    // lists explicitly instead.
    let listed = run(&["image", "ls", "--quiet", "--no-trunc"])?;
    let dangling = run(&[
        "image",
        "ls",
        "--quiet",
        "--no-trunc",
        "--filter",
        "dangling=true",
    ])?;
    let image_ids = unique_lines(&format!("{listed}\n{dangling}"));
    let mut images: Vec<Image> = inspect::<ImageInspect>("image", &image_ids)?
        .into_iter()
        .map(Image::from)
        .collect();

    let container_ids = unique_lines(&run(&[
        "container",
        "ls",
        "--all",
        "--quiet",
        "--no-trunc",
    ])?);
    let containers = inspect::<ContainerInspect>("container", &container_ids)?;
    attach_containers(&mut images, containers);

    // Optional: it only adds Docker's own totals to the header.
    let usage = run(&["system", "df", "--format", "{{json .}}"])
        .ok()
        .and_then(|out| parse_usage(&out));

    images.sort_by(|a, b| b.size.cmp(&a.size).then_with(|| a.name().cmp(b.name())));
    Ok(Snapshot { images, usage })
}

/// Removes the image with ID `id` and all its tags. Blocking: call it off
/// the UI thread.
///
/// Its tags are read again first, so that a tag moved to another image since
/// the list was loaded is left alone. Without `--force`, Docker refuses to
/// remove an image that containers use.
pub fn remove_image(id: &str) -> Result<(), String> {
    let current = inspect::<ImageInspect>("image", &[id.to_owned()])?;
    let Some(image) = current.into_iter().next().map(Image::from) else {
        return Err("the image no longer exists".into());
    };
    let refs = removal_refs(&image);
    let mut args = vec!["image", "rm"];
    args.extend(refs.iter().map(String::as_str));
    run(&args).map(|_| ())
}

/// What to pass to `docker image rm`: every tag, because removing an image
/// by ID fails while it has several (removing its last tag deletes it), or
/// the ID for an untagged image.
fn removal_refs(image: &Image) -> Vec<String> {
    if image.tags.is_empty() {
        vec![image.id.clone()]
    } else {
        image.tags.clone()
    }
}

fn run(args: &[&str]) -> Result<String, String> {
    let output = Command::new("docker")
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("cannot run docker: {e}"))?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    } else {
        Err(error_message(&output.stderr))
    }
}

/// Runs `docker <kind> inspect` on `ids`, in batches.
///
/// An object removed between listing and inspecting makes `docker inspect`
/// fail, but it still prints the others: those are kept.
fn inspect<T: DeserializeOwned>(kind: &str, ids: &[String]) -> Result<Vec<T>, String> {
    let mut all = Vec::new();
    for batch in ids.chunks(INSPECT_BATCH) {
        let output = Command::new("docker")
            .args([kind, "inspect"])
            .args(batch)
            .stdin(Stdio::null())
            .output()
            .map_err(|e| format!("cannot run docker: {e}"))?;
        let stdout = String::from_utf8_lossy(&output.stdout);
        if !output.status.success() && !stdout.trim_start().starts_with('[') {
            return Err(error_message(&output.stderr));
        }
        let parsed: Vec<T> = serde_json::from_str(&stdout)
            .map_err(|e| format!("unexpected output from docker {kind} inspect: {e}"))?;
        all.extend(parsed);
    }
    Ok(all)
}

fn error_message(stderr: &[u8]) -> String {
    let text = String::from_utf8_lossy(stderr);
    // The prefix says nothing the context does not, and takes room in the footer.
    let text = text
        .trim()
        .trim_start_matches("Error response from daemon: ");
    if text.is_empty() {
        "docker failed without an error message".to_owned()
    } else {
        text.to_owned()
    }
}

/// Non-empty lines, without duplicates, in order. An image with several tags
/// is listed once per tag.
fn unique_lines(text: &str) -> Vec<String> {
    let mut seen = HashSet::new();
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && seen.insert(*line))
        .map(str::to_owned)
        .collect()
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct ImageInspect {
    id: String,
    repo_tags: Option<Vec<String>>,
    created: Option<String>,
    size: Option<i64>,
}

impl From<ImageInspect> for Image {
    fn from(raw: ImageInspect) -> Self {
        let tags = raw
            .repo_tags
            .unwrap_or_default()
            .into_iter()
            .filter(|tag| tag != "<none>:<none>")
            .collect();
        Image {
            id: raw.id,
            tags,
            created: raw.created,
            size: raw.size.unwrap_or(0).max(0) as u64,
            containers: Vec::new(),
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct ContainerInspect {
    #[serde(default)]
    name: String,
    /// ID of the image the container was created from.
    image: String,
    state: Option<ContainerState>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct ContainerState {
    status: String,
}

fn attach_containers(images: &mut [Image], containers: Vec<ContainerInspect>) {
    // Podman reports IDs without the `sha256:` prefix.
    let key = |id: &str| id.strip_prefix("sha256:").unwrap_or(id).to_owned();
    let mut by_image: HashMap<String, Vec<Container>> = HashMap::new();
    for raw in containers {
        by_image
            .entry(key(&raw.image))
            .or_default()
            .push(Container {
                name: raw.name.trim_start_matches('/').to_owned(),
                state: raw.state.map_or_else(|| "unknown".to_owned(), |s| s.status),
            });
    }
    for image in images {
        if let Some(mut containers) = by_image.remove(&key(&image.id)) {
            containers.sort_by(|a, b| {
                b.is_active()
                    .cmp(&a.is_active())
                    .then_with(|| a.name.cmp(&b.name))
            });
            image.containers = containers;
        }
    }
}

/// Picks the `Images` row of `docker system df --format '{{json .}}'`.
fn parse_usage(output: &str) -> Option<Usage> {
    output.lines().find_map(|line| {
        let row: HashMap<String, serde_json::Value> = serde_json::from_str(line).ok()?;
        let field = |name: &str| match row.get(name)? {
            serde_json::Value::String(s) => Some(s.clone()),
            other => Some(other.to_string()),
        };
        (field("Type")? == "Images").then_some(())?;
        Some(Usage {
            total: field("TotalCount")?,
            active: field("Active")?,
            size: field("Size")?,
            reclaimable: field("Reclaimable")?,
        })
    })
}

/// Seconds since the Unix epoch for an RFC 3339 timestamp such as
/// `2024-02-14T18:50:55.123456789Z` or `2024-02-14T19:50:55+01:00`.
pub fn parse_rfc3339(text: &str) -> Option<i64> {
    let bytes = text.as_bytes();
    if bytes.len() < 20 || bytes[4] != b'-' || bytes[7] != b'-' || bytes[13] != b':' {
        return None;
    }
    let num = |from: usize, to: usize| text.get(from..to)?.parse::<i64>().ok();
    let (year, month, day) = (num(0, 4)?, num(5, 7)?, num(8, 10)?);
    let (hour, minute, second) = (num(11, 13)?, num(14, 16)?, num(17, 19)?);

    let mut rest = &text[19..];
    if let Some(fraction) = rest.strip_prefix('.') {
        rest = fraction.trim_start_matches(|c: char| c.is_ascii_digit());
    }
    let offset = match rest {
        "Z" | "z" => 0,
        _ => {
            let sign = match rest.as_bytes().first()? {
                b'+' => 1,
                b'-' => -1,
                _ => return None,
            };
            let hours: i64 = rest.get(1..3)?.parse().ok()?;
            let minutes: i64 = rest.get(4..6)?.parse().ok()?;
            sign * (hours * 3600 + minutes * 60)
        }
    };
    Some(days_from_civil(year, month, day) * 86_400 + hour * 3600 + minute * 60 + second - offset)
}

/// Days since 1970-01-01 for a proleptic Gregorian date (Howard Hinnant's algorithm).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let year_of_era = year - era * 400;
    let day_of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Trimmed-down `docker image inspect` output (Docker 27).
    const IMAGES: &str = r#"[
        {
            "Id": "sha256:4f67c83422ec747235357c04556616234e66fc3fa39cb4f40b2d4441ddd8f100",
            "RepoTags": ["nginx:latest", "nginx:1.27"],
            "RepoDigests": ["nginx@sha256:0a399eb16751829e1af26fea27b20c3ec28d7ab1fb72182879dcae1cca21206a"],
            "Created": "2024-10-02T17:55:35Z",
            "Size": 187694648,
            "Os": "linux"
        },
        {
            "Id": "sha256:a1b2c3d4e5f60718293a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c6d7e8f9",
            "RepoTags": [],
            "Created": "2024-09-01T08:00:00.123456789Z",
            "Size": 52000000
        },
        {
            "Id": "sha256:ffffeeeeddddccccbbbbaaaa99998888777766665555444433332222111100",
            "RepoTags": null,
            "Size": 1000
        }
    ]"#;

    /// Trimmed-down `docker container inspect` output.
    const CONTAINERS: &str = r#"[
        {
            "Id": "0d5c1e9f",
            "Name": "/web",
            "Image": "sha256:4f67c83422ec747235357c04556616234e66fc3fa39cb4f40b2d4441ddd8f100",
            "State": {"Status": "exited", "Running": false},
            "Config": {"Image": "nginx:latest"}
        },
        {
            "Id": "8a7f2b33",
            "Name": "/api",
            "Image": "sha256:4f67c83422ec747235357c04556616234e66fc3fa39cb4f40b2d4441ddd8f100",
            "State": {"Status": "running", "Running": true}
        },
        {
            "Id": "77aa0011",
            "Name": "/old",
            "Image": "sha256:ffffeeeeddddccccbbbbaaaa99998888777766665555444433332222111100",
            "State": {"Status": "created", "Running": false}
        }
    ]"#;

    fn images() -> Vec<Image> {
        let raw: Vec<ImageInspect> = serde_json::from_str(IMAGES).unwrap();
        let mut images: Vec<Image> = raw.into_iter().map(Image::from).collect();
        attach_containers(&mut images, serde_json::from_str(CONTAINERS).unwrap());
        images
    }

    #[test]
    fn parses_image_inspect() {
        let images = images();
        assert_eq!(images.len(), 3);
        let nginx = &images[0];
        assert_eq!(nginx.tags, ["nginx:latest", "nginx:1.27"]);
        assert_eq!(nginx.name(), "nginx:latest");
        assert_eq!(nginx.short_id(), "4f67c83422ec");
        assert_eq!(nginx.size, 187_694_648);
        assert_eq!(nginx.created.as_deref(), Some("2024-10-02T17:55:35Z"));
        assert_eq!(images[1].name(), "<none>");
        assert!(images[2].tags.is_empty());
        assert_eq!(images[2].created, None);
    }

    #[test]
    fn links_containers_and_classifies_images() {
        let images = images();
        let nginx = &images[0];
        let names: Vec<_> = nginx.containers.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["api", "web"], "running containers come first");
        assert_eq!(nginx.active_containers(), 1);
        assert_eq!(nginx.status(), ImageStatus::InUse);
        assert_eq!(images[1].status(), ImageStatus::Dangling);
        // Untagged, but a stopped container still uses it.
        assert_eq!(images[2].status(), ImageStatus::Stopped);

        let mut unused = images[0].clone();
        unused.containers.clear();
        assert_eq!(unused.status(), ImageStatus::Unused);
    }

    #[test]
    fn podman_ids_without_prefix_still_match() {
        let mut images = vec![Image {
            id: "abc123".into(),
            tags: vec!["x:1".into()],
            created: None,
            size: 1,
            containers: vec![],
        }];
        let containers = vec![ContainerInspect {
            name: "c".into(),
            image: "sha256:abc123".into(),
            state: Some(ContainerState {
                status: "running".into(),
            }),
        }];
        attach_containers(&mut images, containers);
        assert_eq!(images[0].status(), ImageStatus::InUse);
    }

    #[test]
    fn parses_system_df() {
        let output = concat!(
            r#"{"Active":"2","Reclaimable":"1.234GB (45%)","Size":"2.7GB","TotalCount":"7","Type":"Images"}"#,
            "\n",
            r#"{"Active":"1","Reclaimable":"0B (0%)","Size":"12kB","TotalCount":"3","Type":"Containers"}"#,
            "\n"
        );
        let usage = parse_usage(output).unwrap();
        assert_eq!(
            usage,
            Usage {
                total: "7".into(),
                active: "2".into(),
                size: "2.7GB".into(),
                reclaimable: "1.234GB (45%)".into(),
            }
        );
        assert_eq!(parse_usage("not json\n"), None);
    }

    #[test]
    fn removal_uses_tags_or_the_id() {
        let images = images();
        assert_eq!(removal_refs(&images[0]), ["nginx:latest", "nginx:1.27"]);
        assert_eq!(removal_refs(&images[1]), [images[1].id.clone()]);
        assert_eq!(images[0].label(), "nginx:latest");
        assert_eq!(images[1].label(), "a1b2c3d4e5f6");
    }

    #[test]
    fn only_images_without_containers_can_be_removed() {
        let images = images();
        assert_eq!(images[1].removal_blocker(), None);
        assert_eq!(
            images[0].removal_blocker().as_deref(),
            Some("used by api (running), web (exited); remove those containers first")
        );

        let mut busy = images[2].clone();
        busy.containers = (1..=5)
            .map(|i| Container {
                name: format!("c{i}"),
                state: "exited".into(),
            })
            .collect();
        assert_eq!(
            busy.removal_blocker().as_deref(),
            Some(
                "used by c1 (exited), c2 (exited), c3 (exited) and 2 more; \
                 remove those containers first"
            )
        );
    }

    #[test]
    fn error_messages_drop_the_daemon_prefix() {
        assert_eq!(
            error_message(b"Error response from daemon: conflict: unable to remove\n"),
            "conflict: unable to remove"
        );
        assert_eq!(error_message(b"permission denied\n"), "permission denied");
        assert_eq!(
            error_message(b"  \n"),
            "docker failed without an error message"
        );
    }

    #[test]
    fn unique_lines_drop_duplicates_and_blanks() {
        assert_eq!(unique_lines("a\nb\n\na\n c \n"), ["a", "b", "c"]);
    }

    #[test]
    fn rfc3339_timestamps() {
        assert_eq!(parse_rfc3339("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(parse_rfc3339("2000-03-01T00:00:00Z"), Some(951_868_800));
        assert_eq!(
            parse_rfc3339("2024-10-02T17:55:35.123456789Z"),
            Some(1_727_891_735)
        );
        assert_eq!(
            parse_rfc3339("2024-10-02T19:55:35+02:00"),
            parse_rfc3339("2024-10-02T17:55:35Z")
        );
        assert_eq!(parse_rfc3339("yesterday"), None);
        assert_eq!(parse_rfc3339("2024-10-02T17:55:35"), None);
    }
}
