//! Images, read with `docker image inspect`, and their removal.

use std::collections::HashMap;

use serde::Deserialize;

use super::{Container, inspect, run, short_id, unique_lines};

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
    pub const ALL: [ImageStatus; 4] = [
        ImageStatus::InUse,
        ImageStatus::Stopped,
        ImageStatus::Unused,
        ImageStatus::Dangling,
    ];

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
        short_id(&self.id)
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

/// All images, largest first.
pub(super) fn list() -> Result<Vec<Image>, String> {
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
    let ids = unique_lines(&format!("{listed}\n{dangling}"));
    let mut images: Vec<Image> = inspect::<ImageInspect>("image", &[], &ids)?
        .into_iter()
        .map(Image::from)
        .collect();
    images.sort_by(|a, b| b.size.cmp(&a.size).then_with(|| a.name().cmp(b.name())));
    Ok(images)
}

/// Removes the image with ID `id` and all its tags. Blocking: call it off
/// the UI thread.
///
/// Its tags are read again first, so that a tag moved to another image since
/// the list was loaded is left alone. Without `--force`, Docker refuses to
/// remove an image that containers use.
pub fn remove_image(id: &str) -> Result<(), String> {
    let current = inspect::<ImageInspect>("image", &[], &[id.to_owned()])?;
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

/// Gives each image the containers created from it.
pub(super) fn attach_containers(images: &mut [Image], containers: &[Container]) {
    // Podman reports IDs without the `sha256:` prefix.
    let key = |id: &str| id.strip_prefix("sha256:").unwrap_or(id).to_owned();
    let mut by_image: HashMap<String, Vec<Container>> = HashMap::new();
    for container in containers {
        by_image
            .entry(key(&container.image_id))
            .or_default()
            .push(container.clone());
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

    const NGINX: &str = "sha256:4f67c83422ec747235357c04556616234e66fc3fa39cb4f40b2d4441ddd8f100";
    const UNTAGGED: &str = "sha256:ffffeeeeddddccccbbbbaaaa99998888777766665555444433332222111100";

    fn container(name: &str, image_id: &str, state: &str) -> Container {
        Container {
            name: name.into(),
            image_id: image_id.into(),
            state: state.into(),
            ..Container::default()
        }
    }

    fn images() -> Vec<Image> {
        let raw: Vec<ImageInspect> = serde_json::from_str(IMAGES).unwrap();
        let mut images: Vec<Image> = raw.into_iter().map(Image::from).collect();
        let containers = [
            container("web", NGINX, "exited"),
            container("api", NGINX, "running"),
            container("old", UNTAGGED, "created"),
        ];
        attach_containers(&mut images, &containers);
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
        attach_containers(&mut images, &[container("c", "sha256:abc123", "running")]);
        assert_eq!(images[0].status(), ImageStatus::InUse);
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
            .map(|i| container(&format!("c{i}"), UNTAGGED, "exited"))
            .collect();
        assert_eq!(
            busy.removal_blocker().as_deref(),
            Some(
                "used by c1 (exited), c2 (exited), c3 (exited) and 2 more; \
                 remove those containers first"
            )
        );
    }
}
