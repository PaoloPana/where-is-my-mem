//! The containers view.

use ratatui::Frame;
use ratatui::layout::{Constraint, Rect};
use ratatui::style::{Color, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Cell, Row};

use super::{
    Column, Listing, age, column, counts_line, display_date, field, mark, render_details,
    render_list, right, status_span, unix_now,
};
use crate::app::DockerTab;
use crate::docker::{Container, Mount, is_anonymous_name, parse_rfc3339, short_id, state_label};
use crate::format::{human_count, human_duration, human_size_decimal};
use crate::i18n::{tr, tr_key};
use crate::ui::truncate_left;

const COLUMNS: [Column; 6] = [
    column(tr_key!("Container"), Constraint::Fill(1)),
    column(tr_key!("Image"), Constraint::Fill(1)),
    column(tr_key!("State"), Constraint::Length(13)),
    column(tr_key!("Since"), Constraint::Length(24)),
    right(tr_key!("Size"), Constraint::Length(10)),
    right(tr_key!("Volumes"), Constraint::Length(8)),
];

fn color(state: &str) -> Color {
    match state {
        "running" => Color::Green,
        "paused" | "restarting" => Color::Cyan,
        "exited" | "created" => Color::Yellow,
        "dead" | "removing" => Color::Red,
        _ => Color::Gray,
    }
}

pub(super) fn render(
    frame: &mut Frame,
    table: Rect,
    details: Rect,
    block: Block,
    tab: &mut DockerTab,
) {
    let containers = tab.snapshot.as_ref().map_or(&[][..], |s| &s.containers);
    let running = containers.iter().filter(|c| c.is_active()).count();
    let counts = [
        (tr!("running"), running, Color::Green),
        (tr!("stopped"), containers.len() - running, Color::Yellow),
    ];
    let now = unix_now();
    let marked = tab.containers.marked.clone();
    render_list(
        frame,
        table,
        block.title_bottom(counts_line(counts)),
        &mut tab.containers,
        Listing {
            columns: &COLUMNS,
            len: containers.len(),
            empty: Line::from(tr!("No containers.")).dim(),
        },
        |range| {
            containers[range]
                .iter()
                .map(|container| {
                    let volumes = container.volumes().count();
                    Row::new(vec![
                        Cell::from(mark(
                            Line::from(container.name.clone()),
                            marked.contains(&container.id),
                        )),
                        Cell::from(container.image.clone()),
                        Cell::from(status_span(
                            state_label(&container.state),
                            color(&container.state),
                        )),
                        Cell::from(since(container, now)),
                        Cell::from(
                            Line::from(human_size_decimal(container.size_rw)).right_aligned(),
                        ),
                        Cell::from(
                            Line::from(if volumes == 0 {
                                "—".to_owned()
                            } else {
                                volumes.to_string()
                            })
                            .right_aligned(),
                        ),
                    ])
                })
                .collect()
        },
    );
    render_details(
        frame,
        details,
        containers.get(tab.containers.selected).map(detail_lines),
    );
}

/// What `docker ps` says in its STATUS column: "up 2 hours",
/// "exited (0) 3 days ago", "created 1 hour ago".
fn since(container: &Container, now: i64) -> String {
    let seconds = |time: &Option<String>| time.as_deref().and_then(parse_rfc3339).map(|t| now - t);
    match container.state.as_str() {
        "running" => match seconds(&container.started) {
            Some(s) => tr!("up {}", human_duration(s)),
            None => tr!("up").to_owned(),
        },
        "exited" => match seconds(&container.finished) {
            Some(_) => tr!(
                "exited ({}) {}",
                container.exit_code,
                age(container.finished.as_deref(), now)
            ),
            None => tr!("exited ({})", container.exit_code),
        },
        "created" => tr!("created {}", age(container.created.as_deref(), now)),
        other => state_label(other).to_owned(),
    }
}

fn detail_lines(container: &Container) -> Vec<Line<'static>> {
    let explanation = if container.is_active() {
        tr!("Running: its writable layer and volumes are in use.")
    } else {
        tr!("Stopped: `docker container prune` would remove it; its volumes stay.")
    };
    let image = if container.image_id.is_empty() {
        container.image.clone()
    } else {
        format!("{} ({})", container.image, short_id(&container.image_id))
    };
    let mut times = Vec::new();
    for (label, time) in [
        (tr_key!("created {}"), &container.created),
        (tr_key!("started {}"), &container.started),
        (tr_key!("finished {}"), &container.finished),
    ] {
        if let Some(time) = time {
            times.push(crate::i18n::fill(
                crate::i18n::translate(label),
                &[&display_date(time)],
            ));
        }
    }
    let mounts = if container.mounts.is_empty() {
        Span::raw(tr!("none")).dim()
    } else {
        let list: Vec<String> = container.mounts.iter().map(mount_label).collect();
        Span::raw(list.join(", "))
    };

    vec![
        field(tr!("Status"),
            vec![
                status_span(state_label(&container.state), color(&container.state)).bold(),
                Span::raw(match container.state.as_str() {
                    "exited" => tr!(" (exit code {})", container.exit_code),
                    _ => String::new(),
                }),
                Span::raw(format!("  {explanation}")),
                Span::raw(if container.removal_blocker().is_none() {
                    tr!("  Press d to remove it.")
                } else {
                    ""
                })
                .dim(),
            ],
        ),
        field(tr!("Name"), vec![Span::raw(container.name.clone())]),
        field(tr!("ID"), vec![Span::raw(container.id.clone())]),
        field(tr!("Image"), vec![Span::raw(image)]),
        field(tr!("Time"), vec![Span::raw(times.join(" · "))]),
        field(tr!("Size"),
            vec![
                Span::raw(human_size_decimal(container.size_rw)).bold(),
                Span::raw(tr!(
                    " ({} bytes) in its writable layer · {} with the image",
                    human_count(container.size_rw),
                    human_size_decimal(container.size_root_fs)
                ))
                .dim(),
            ],
        ),
        field(tr!("Mounts"), vec![mounts]),
        Line::default(),
        Line::from(tr!(
            "The writable layer holds the files the container added or changed; volumes are listed apart."
        ))
        .dim(),
    ]
}

/// The removal confirmation.
pub(super) fn confirm_lines(container: &Container, text_width: usize) -> Vec<Line<'static>> {
    let mut lines = vec![
        Line::from(tr!("Remove this container?")).bold(),
        Line::default(),
        Line::from(truncate_left(&container.name, text_width)),
        Line::from(tr!(
            "{} · {} · {} in its writable layer",
            container.image,
            state_label(&container.state),
            human_size_decimal(container.size_rw)
        ))
        .dim(),
        Line::default(),
        Line::from(tr!("The files it added or changed are deleted with it.")).dim(),
    ];
    let volumes: Vec<String> = container
        .volumes()
        .map(|name| {
            if is_anonymous_name(name) {
                tr!("{} (anonymous)", short_id(name))
            } else {
                name.to_owned()
            }
        })
        .collect();
    if !volumes.is_empty() {
        lines.push(Line::from(tr!("Its volumes stay: {}.", volumes.join(", "))).dim());
    }
    lines
}

/// `appdata → /data`, with anonymous volume names shortened, or
/// `/host/path → /path (bind)` for other mounts.
fn mount_label(mount: &Mount) -> String {
    match (mount.kind.as_str(), &mount.name) {
        ("volume", Some(name)) if is_anonymous_name(name) => {
            format!("{}… → {}", short_id(name), mount.destination)
        }
        ("volume", Some(name)) => format!("{name} → {}", mount.destination),
        (kind, _) => format!("{} → {} ({kind})", mount.source, mount.destination),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::docker_view::tests::text;

    const NOW: &str = "2026-11-28T12:00:00Z";

    fn container(state: &str) -> Container {
        Container {
            name: "web".into(),
            state: state.into(),
            exit_code: 137,
            created: Some("2026-11-25T12:00:00Z".into()),
            started: Some("2026-11-28T10:00:00Z".into()),
            finished: Some("2026-11-28T11:30:00Z".into()),
            ..Container::default()
        }
    }

    #[test]
    fn since_reads_like_docker_ps() {
        let now = parse_rfc3339(NOW).unwrap();
        assert_eq!(since(&container("running"), now), "up 2 hours");
        assert_eq!(
            since(&container("exited"), now),
            "exited (137) 30 minutes ago"
        );
        assert_eq!(since(&container("created"), now), "created 3 days ago");
        assert_eq!(since(&container("paused"), now), "paused");
        let mut never_finished = container("exited");
        never_finished.finished = None;
        assert_eq!(since(&never_finished, now), "exited (137)");
    }

    #[test]
    fn confirmation_says_what_stays() {
        let mut c = container("exited");
        c.image = "tools:dev".into();
        c.size_rw = 5_000_000;
        c.mounts = vec![
            Mount {
                kind: "volume".into(),
                name: Some("appdata".into()),
                ..Mount::default()
            },
            Mount {
                kind: "volume".into(),
                name: Some("a".repeat(64)),
                ..Mount::default()
            },
        ];
        let lines: Vec<String> = confirm_lines(&c, 70).iter().map(text).collect();
        assert_eq!(lines[0], "Remove this container?");
        assert_eq!(
            lines[3],
            "tools:dev · exited · 5.0 MB in its writable layer"
        );
        assert_eq!(
            lines[6],
            "Its volumes stay: appdata, aaaaaaaaaaaa (anonymous)."
        );
        assert_eq!(lines.len(), 7);

        c.mounts.clear();
        let lines: Vec<String> = confirm_lines(&c, 70).iter().map(text).collect();
        assert!(!lines.iter().any(|l| l.contains("volumes stay")));
    }

    #[test]
    fn details_list_mounts_compactly() {
        let mut c = container("exited");
        c.mounts = vec![
            Mount {
                kind: "volume".into(),
                name: Some("a".repeat(64)),
                destination: "/cache".into(),
                ..Mount::default()
            },
            Mount {
                kind: "volume".into(),
                name: Some("appdata".into()),
                destination: "/data".into(),
                ..Mount::default()
            },
            Mount {
                kind: "bind".into(),
                source: "/home/me/src".into(),
                destination: "/src".into(),
                ..Mount::default()
            },
        ];
        let lines = detail_lines(&c);
        assert_eq!(
            text(&lines[6]),
            format!(
                "{:<11}aaaaaaaaaaaa… → /cache, appdata → /data, /home/me/src → /src (bind)",
                "Mounts"
            )
        );
    }
}
