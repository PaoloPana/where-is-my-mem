//! The build cache view.

use ratatui::Frame;
use ratatui::layout::{Constraint, Rect};
use ratatui::style::{Color, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Cell, Row};

use super::{
    Column, Listing, column, counts_line, display_date, field, render_details, render_list, right,
    size_cell, size_text, status_span,
};
use crate::app::DockerTab;
use crate::docker::{CacheRecord, CacheStatus};
use crate::i18n::{tr, tr_key};

const COLUMNS: [Column; 6] = [
    column(tr_key!("Step"), Constraint::Fill(1)),
    column(tr_key!("Type"), Constraint::Length(16)),
    column(tr_key!("Last used"), Constraint::Length(18)),
    right(tr_key!("Uses"), Constraint::Length(5)),
    right(tr_key!("Size"), Constraint::Length(10)),
    column(tr_key!("Status"), Constraint::Length(14)),
];

fn color(status: CacheStatus) -> Color {
    match status {
        CacheStatus::InUse => Color::Green,
        CacheStatus::Shared => Color::Yellow,
        CacheStatus::Reclaimable => Color::LightBlue,
    }
}

pub(super) fn render(
    frame: &mut Frame,
    table: Rect,
    details: Rect,
    block: Block,
    tab: &mut DockerTab,
) {
    let snapshot = tab.snapshot.as_ref();
    let records = snapshot.map_or(&[][..], |s| &s.build_cache);
    let counts = CacheStatus::ALL.map(|s| {
        let n = records.iter().filter(|r| r.status() == s).count();
        (s.label(), n, color(s))
    });
    let empty = match snapshot.and_then(|s| s.df_error.as_deref()) {
        Some(error) => Line::from(tr!("Cannot read the build cache: {}", error)).red(),
        None => Line::from(tr!("The build cache is empty.")).dim(),
    };
    render_list(
        frame,
        table,
        block.title_bottom(counts_line(counts)),
        &mut tab.build_cache,
        Listing {
            columns: &COLUMNS,
            len: records.len(),
            empty,
        },
        |range| {
            records[range]
                .iter()
                .map(|record| {
                    let status = record.status();
                    Row::new(vec![
                        Cell::from(step(record)),
                        Cell::from(record.kind.clone()),
                        Cell::from(record.last_used_since.clone()),
                        Cell::from(Line::from(record.usage_count.to_string()).right_aligned()),
                        size_cell(record.size),
                        Cell::from(status_span(status.label(), color(status))),
                    ])
                })
                .collect()
        },
    );
    render_details(
        frame,
        details,
        records.get(tab.build_cache.selected).map(detail_lines),
    );
}

/// The prune confirmation, for `records` reclaimable records of `size` bytes.
pub(super) fn confirm_lines(records: usize, size: u64) -> Vec<Line<'static>> {
    let size = size_text(Some(size));
    let removes = if records == 1 {
        tr!("Removes 1 reclaimable record, about {}.", size)
    } else {
        tr!("Removes {} reclaimable records, about {}.", records, size)
    };
    vec![
        Line::from(tr!("Prune the build cache?")).bold(),
        Line::default(),
        Line::from(removes),
        Line::from(tr!("Records in use or shared with images stay.")).dim(),
        Line::default(),
        Line::from(tr!(
            "Builds that need them again will be slower until the cache is rebuilt."
        ))
        .dim(),
    ]
}

/// What produced the record, or its ID when Docker gives no description.
fn step(record: &CacheRecord) -> String {
    if record.description.is_empty() {
        record.id.clone()
    } else {
        record.description.clone()
    }
}

fn detail_lines(record: &CacheRecord) -> Vec<Line<'static>> {
    let status = record.status();
    let last_used = if record.last_used.is_empty() {
        tr!("never").to_owned()
    } else {
        let uses = match record.usage_count {
            1 => tr!("once").to_owned(),
            n => tr!("{} times", n),
        };
        tr!(
            "{} ({}) · used {}",
            display_date(&record.last_used),
            record.last_used_since,
            uses
        )
    };
    vec![
        field(
            tr!("Status"),
            vec![
                status_span(status.label(), color(status)).bold(),
                Span::raw(format!("  {}", status.explanation())),
                Span::raw(if status == CacheStatus::Reclaimable {
                    tr!("  Press p to prune the reclaimable records.")
                } else {
                    ""
                })
                .dim(),
            ],
        ),
        field(tr!("Step"), vec![Span::raw(step(record))]),
        field(tr!("ID"), vec![Span::raw(record.id.clone())]),
        field(tr!("Type"), vec![Span::raw(record.kind.clone())]),
        field(
            tr!("Created"),
            vec![Span::raw(display_date(&record.created))],
        ),
        field(tr!("Last used"), vec![Span::raw(last_used)]),
        field(tr!("Size"), vec![Span::raw(size_text(record.size)).bold()]),
        Line::default(),
        Line::from(tr!(
            "Build cache sizes come from `docker system df` and are rounded by Docker."
        ))
        .dim(),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::docker_view::tests::text;

    #[test]
    fn steps_fall_back_to_the_id() {
        let mut record = CacheRecord {
            id: "k1".into(),
            ..CacheRecord::default()
        };
        assert_eq!(step(&record), "k1");
        record.description = "[2/5] RUN make".into();
        assert_eq!(step(&record), "[2/5] RUN make");
    }

    #[test]
    fn prune_confirmation_counts_records() {
        let lines: Vec<String> = confirm_lines(3, 11_000_063).iter().map(text).collect();
        assert_eq!(lines[0], "Prune the build cache?");
        assert_eq!(lines[2], "Removes 3 reclaimable records, about 11.0 MB.");
        assert!(lines.last().unwrap().contains("slower"));
        let one: Vec<String> = confirm_lines(1, 63).iter().map(text).collect();
        assert_eq!(one[2], "Removes 1 reclaimable record, about 63 B.");
    }

    #[test]
    fn details_describe_use() {
        let record = CacheRecord {
            id: "k1".into(),
            last_used: "2026-11-28 08:45:52.042184684 +0000 UTC".into(),
            last_used_since: "2 days ago".into(),
            usage_count: 4,
            shared: true,
            ..CacheRecord::default()
        };
        let lines = detail_lines(&record);
        assert!(text(&lines[0]).contains("● shared"));
        assert_eq!(
            text(&lines[5]),
            format!(
                "{:<11}2026-11-28 08:45:52 UTC (2 days ago) · used 4 times",
                "Last used"
            )
        );
    }
}
