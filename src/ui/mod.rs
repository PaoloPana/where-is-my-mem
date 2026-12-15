//! Screen layout and widgets.
//!
//! The first row holds the tabs (when Docker is available) followed by the
//! active tab's summary. The disk tab looks like this:
//!
//! ```text
//! ┌ tabs │ current path, total size, size mode ──────────────────┐
//! │ directory list               │ extensions                    │
//! ├──────────────────────────────┴───────────────────────────────┤
//! │ treemap                                                      │
//! └ footer: key bindings or status, scan summary ────────────────┘
//! ```
//!
//! While the scan or a rescan runs, the list's title says sizes are partial
//! and the footer shows its progress instead of the scan's summary. Dialogs (such
//! as the move-to-trash confirmation) are drawn on top.

mod docker_view;
mod help_view;
mod settings_view;
pub mod treemap_view;

use std::path::MAIN_SEPARATOR;
use std::sync::atomic::Ordering;

use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Cell, Clear, Padding, Paragraph, Row, Table, TableState};

use crate::app::{
    Answer, App, Browser, Overlay, Question, ScanJob, ScanState, Status, Tab, TrashItem,
};
use crate::extensions::OTHER_COLOR;
use crate::format::{decimal, human_count, human_size, percent};
use crate::i18n::tr;
use crate::scan::EntryKind;
use crate::settings::DeleteMethod;
use crate::tree::NodeId;

const SPINNER: [char; 10] = ['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];

pub fn render(frame: &mut Frame, app: &mut App) {
    let [top, body] =
        Layout::vertical([Constraint::Length(1), Constraint::Fill(1)]).areas(frame.area());
    let (tabs, span_tabs) = tab_bar(app);
    let [tabs_area, header] =
        Layout::horizontal([Constraint::Length(tabs.width() as u16), Constraint::Fill(1)])
            .areas(top);
    let widths: Vec<usize> = tabs.spans.iter().map(Span::width).collect();
    app.tab_hitboxes = layout_hitboxes(tabs_area, &widths)
        .into_iter()
        .zip(span_tabs)
        .filter_map(|(area, tab)| Some((area, tab?)))
        .collect();
    frame.render_widget(tabs, tabs_area);

    let has_tabs = app.docker.is_some();
    match (app.tab, &mut app.docker) {
        (Tab::Docker, Some(docker)) => docker_view::render(frame, header, body, docker),
        _ => render_browser(frame, header, body, &mut app.disk, has_tabs),
    }
    if let Some(dialog) = &mut app.settings_dialog {
        settings_view::render(frame, dialog, app.settings_path.as_deref());
    }
    if let Some(help) = &mut app.help {
        help_view::render(frame, help);
    }
}

/// App name, then the tabs if there is more than one. Also returns, for
/// each span, the tab it switches to when clicked.
fn tab_bar(app: &App) -> (Line<'static>, Vec<Option<Tab>>) {
    let mut spans = vec![Span::raw(" where-is-my-mem ").reversed().bold()];
    let mut targets = vec![None];
    if app.docker.is_some() {
        spans.push(Span::raw(" "));
        targets.push(None);
        for (tab, label) in [(Tab::Disk, tr!(" 1 Disk ")), (Tab::Docker, " 2 Docker ")] {
            spans.push(if tab == app.tab {
                Span::styled(label, Style::new().fg(Color::Black).bg(Color::Cyan).bold())
            } else {
                Span::raw(label).dim()
            });
            targets.push(Some(tab));
        }
    }
    spans.push(Span::raw(" "));
    targets.push(None);
    (Line::from(spans), targets)
}

fn spinner(elapsed: std::time::Duration) -> char {
    SPINNER[(elapsed.as_millis() / 100) as usize % SPINNER.len()]
}

fn render_browser(
    frame: &mut Frame,
    header: Rect,
    body: Rect,
    browser: &mut Browser,
    has_tabs: bool,
) {
    let [top, map, footer] = Layout::vertical([
        Constraint::Percentage(45),
        Constraint::Min(4),
        Constraint::Length(1),
    ])
    .areas(body);
    let [list, extensions] =
        Layout::horizontal([Constraint::Percentage(62), Constraint::Percentage(38)]).areas(top);

    render_header(frame, header, browser);
    render_entries(frame, list, browser);
    render_extensions(frame, extensions, browser);
    render_treemap(frame, map, browser);
    render_footer(frame, footer, browser, has_tabs);
    render_overlay(frame, browser);
}

/// The current path, one clickable span per folder, then the totals.
fn render_header(frame: &mut Frame, area: Rect, browser: &mut Browser) {
    let crumbs = path_crumbs(browser);
    let last = crumbs.len().saturating_sub(1);
    let mut spans: Vec<Span> = crumbs
        .iter()
        .enumerate()
        .map(|(i, (label, _))| {
            let span = Span::raw(label.clone());
            if i == last { span.bold() } else { span }
        })
        .collect();
    let widths: Vec<usize> = spans.iter().map(Span::width).collect();
    browser.hitboxes.path = layout_hitboxes(area, &widths)
        .into_iter()
        .zip(crumbs.iter().map(|&(_, id)| id))
        .collect();

    let node = browser.tree.node(browser.current);
    spans.push(
        Span::raw(tr!(
            " · {} · {} files · {}",
            human_size(node.size(browser.mode)),
            human_count(node.files),
            browser.mode.label(),
        ))
        .dim(),
    );
    frame.render_widget(Line::from(spans), area);
}

/// The folders from the scanned root down to the current one, each with the
/// text that shows it in the path: the root's full path, then `/name`.
fn path_crumbs(browser: &Browser) -> Vec<(String, NodeId)> {
    let mut chain = vec![browser.current];
    let mut node = browser.current;
    while let Some(parent) = browser.tree.node(node).parent {
        chain.push(parent);
        node = parent;
    }
    chain.reverse();

    let mut crumbs: Vec<(String, NodeId)> = Vec::with_capacity(chain.len());
    for id in chain {
        let label = match crumbs.last() {
            None => browser.tree.path(id).display().to_string(),
            Some((previous, _)) => {
                let name = browser.tree.node(id).name.to_string_lossy();
                // A root such as `/` already ends with the separator.
                if previous.ends_with(MAIN_SEPARATOR) {
                    name.into_owned()
                } else {
                    format!("{MAIN_SEPARATOR}{name}")
                }
            }
        };
        crumbs.push((label, id));
    }
    crumbs
}

fn render_entries(frame: &mut Frame, area: Rect, browser: &mut Browser) {
    let total = browser.tree.node(browser.current).size(browser.mode);
    let count = browser.entries().len();
    let mut title = vec![Span::raw(tr!(" Folder "))];
    if !browser.marked.is_empty() {
        title.push(Span::raw(tr!("· {} marked ", browser.marked.len())));
    }
    if browser.is_scanning() {
        title.push(Span::raw(tr!("· scanning, sizes so far ")).yellow());
    } else if browser.is_rescanning() {
        title.push(Span::raw(tr!("· rescanning, sizes so far ")).yellow());
    }
    let block = Block::bordered().title(Line::from(title)).title_bottom(
        Line::from(format!(" {}/{} ", (browser.selected + 1).min(count), count)).right_aligned(),
    );

    // Only build rows for the visible window: directories can hold millions of entries.
    let row_area = rows_below_header(block.inner(area));
    browser.hitboxes.rows = row_area;
    let height = row_area.height as usize;
    browser.list_height = height;
    browser.list_offset = scroll_into_view(browser.selected, browser.list_offset, height);
    let visible = browser
        .entries()
        .iter()
        .skip(browser.list_offset)
        .take(height);

    let rows = visible.map(|&id| {
        let node = browser.tree.node(id);
        let size = node.size(browser.mode);
        let name = node.name.to_string_lossy();
        let (marker, label) = match node.kind {
            // A folder still being read spins.
            EntryKind::Dir => match browser.reading(id) {
                Some(job) => (
                    Span::styled(
                        format!("{} ", spinner(job.started.elapsed())),
                        Style::new().fg(Color::Yellow).bold(),
                    ),
                    Span::raw(format!("{name}/")).bold(),
                ),
                None => (Span::raw("▸ ").bold(), Span::raw(format!("{name}/")).bold()),
            },
            EntryKind::File => (
                Span::styled(
                    "■ ",
                    Style::new().fg(browser.extensions.color_for(node.name)),
                ),
                Span::raw(name),
            ),
            EntryKind::Other => (
                Span::styled("■ ", Style::new().fg(OTHER_COLOR)),
                Span::raw(name).italic(),
            ),
        };
        // Marked entries trade their type marker for a check mark.
        let (marker, label) = if browser.marked.contains(&id) {
            (
                Span::styled("✓ ", Style::new().fg(Color::Yellow).bold()),
                label.patch_style(Style::new().fg(Color::Yellow)),
            )
        } else {
            (marker, label)
        };
        let share = percent(size, total);
        Row::new(vec![
            Cell::from(Line::from(vec![marker, label])),
            Cell::from(Line::from(human_size(size)).right_aligned()),
            Cell::from(format!(
                "{} {:>5}%",
                bar(share / 100.0, 10),
                decimal(share, 1)
            )),
            Cell::from(Line::from(human_count(node.files)).right_aligned()),
        ])
    });

    let header = Row::new(vec![
        Cell::from(tr!("Name")),
        Cell::from(Line::from(tr!("Size")).right_aligned()),
        Cell::from(tr!("Share")),
        Cell::from(Line::from(tr!("Files")).right_aligned()),
    ])
    .bold()
    .underlined();
    let table = Table::new(
        rows,
        [
            Constraint::Fill(1),
            Constraint::Length(10),
            Constraint::Length(17),
            Constraint::Length(10),
        ],
    )
    .header(header)
    .block(block)
    .row_highlight_style(Style::new().add_modifier(Modifier::REVERSED));

    let mut state = TableState::default();
    if count > 0 {
        state.select(Some(browser.selected - browser.list_offset));
    }
    frame.render_stateful_widget(table, area, &mut state);
    let filling = browser.is_scanning()
        || browser
            .rescan
            .as_ref()
            .is_some_and(|rescan| browser.tree.is_within(browser.current, rescan.folder));
    if count == 0 && filling {
        frame.render_widget(
            Line::from(tr!("Nothing found here yet: still scanning")).dim(),
            row_area,
        );
    }
}

/// The extensions of the whole scan, largest first. The highlighted one is
/// drawn in its own colour; while the table has the keys, its frame is cyan
/// and it scrolls to keep that row in view.
fn render_extensions(frame: &mut Frame, area: Rect, browser: &mut Browser) {
    let root_total = browser.tree.node(browser.tree.root()).size(browser.mode);
    let mut block = Block::bordered().title(tr!(" Extensions "));
    if browser.extensions_focused {
        block = block
            .border_style(Style::new().fg(Color::Cyan))
            .title(Line::from(tr!(" ↑↓ highlight · enter back ")).right_aligned());
    }
    let row_area = rows_below_header(block.inner(area));
    browser.hitboxes.extensions = row_area;
    let height = row_area.height as usize;
    browser.ext_height = height;
    let highlighted = browser.highlight_rank();
    if let Some(rank) = highlighted {
        browser.ext_offset = scroll_into_view(rank, browser.ext_offset, height);
    }
    let count = browser.extensions.stats().len();
    browser.ext_offset = browser.ext_offset.min(count.saturating_sub(height));

    let rows = browser
        .extensions
        .stats()
        .iter()
        .enumerate()
        .skip(browser.ext_offset)
        .take(height)
        .map(|(rank, stat)| {
            let size = stat.size(browser.mode);
            let color = browser.extensions.color_at(rank);
            let row = Row::new(vec![
                Cell::from(Span::styled("██", Style::new().fg(color))),
                Cell::from(stat.label().to_owned()),
                Cell::from(Line::from(human_size(size)).right_aligned()),
                Cell::from(
                    Line::from(format!("{}%", decimal(percent(size, root_total), 1)))
                        .right_aligned(),
                ),
                Cell::from(Line::from(human_count(stat.files)).right_aligned()),
            ]);
            if highlighted == Some(rank) {
                row.style(Style::new().fg(Color::Black).bg(color).bold())
            } else {
                row
            }
        });
    let header = Row::new(vec![
        Cell::from(""),
        Cell::from(tr!("Ext")),
        Cell::from(Line::from(tr!("Size")).right_aligned()),
        Cell::from(Line::from(tr!("Share")).right_aligned()),
        Cell::from(Line::from(tr!("Files")).right_aligned()),
    ])
    .bold()
    .underlined();
    let table = Table::new(
        rows,
        [
            Constraint::Length(2),
            Constraint::Fill(1),
            Constraint::Length(10),
            Constraint::Length(6),
            Constraint::Length(9),
        ],
    )
    .header(header)
    .block(block);
    frame.render_widget(table, area);
}

/// The treemap, titled with the selected entry's path and, while an
/// extension is highlighted, how much of the current folder it takes.
fn render_treemap(frame: &mut Frame, area: Rect, browser: &mut Browser) {
    let title = match browser.selected_id() {
        Some(id) => tr!(" Treemap · {} ", browser.tree.path(id).display()),
        None => tr!(" Treemap ").to_owned(),
    };
    let mut block = Block::new().borders(Borders::TOP).title(title);
    if let Some(summary) = highlight_summary(browser) {
        block = block.title(summary.right_aligned());
    }
    let inner = block.inner(area);
    browser.hitboxes.treemap = inner;
    frame.render_widget(block, area);
    treemap_view::render(frame.buffer_mut(), inner, browser);
}

/// `■ jpg: 340 files, 1.2 GiB · 12.3% of this folder`, for the current
/// folder and below, with the extension's colour.
fn highlight_summary(browser: &mut Browser) -> Option<Line<'static>> {
    let total = browser.highlight_total()?;
    let ext = browser.highlight.as_deref()?;
    let label = if ext.is_empty() { tr!("(none)") } else { ext };
    let color = browser.extensions.color_of(ext);
    let folder = browser.tree.node(browser.current).size(browser.mode);
    let text = if total.files == 0 {
        tr!(" {}: none in this folder ", label)
    } else {
        let size = total.size(browser.mode);
        let files = if total.files == 1 {
            tr!("1 file").to_owned()
        } else {
            tr!("{} files", human_count(total.files))
        };
        tr!(
            " {}: {}, {} · {}% of this folder ",
            label,
            files,
            human_size(size),
            decimal(percent(size, folder), 1),
        )
    };
    Some(Line::from(vec![
        Span::styled(" ■", Style::new().fg(color)),
        Span::raw(text).bold(),
    ]))
}

fn render_footer(frame: &mut Frame, area: Rect, browser: &Browser, has_tabs: bool) {
    // A status message gets the whole row; otherwise the keys and the scan summary.
    if let Some(status) = &browser.status {
        frame.render_widget(status_line(status), area);
        return;
    }
    let keys = disk_keys(browser, has_tabs);

    let summary = match (&browser.scan, &browser.rescan) {
        (ScanState::Running(job), _) => {
            let found = browser.tree.node(browser.tree.root()).disk;
            scan_progress(job, tr!("Scanning"), found)
        }
        (_, Some(rescan)) => scan_progress(
            &rescan.job,
            &tr!("Rescanning {}", rescan.name),
            browser.tree.node(rescan.folder).disk,
        ),
        (
            ScanState::Done {
                time,
                errors,
                entries,
            },
            None,
        ) => Line::from(tr!(
            "{} entries scanned in {}s · {} errors ",
            human_count(*entries),
            decimal(time.as_secs_f64(), 1),
            human_count(*errors),
        ))
        .dim(),
    };
    let [left, right] = Layout::horizontal([
        Constraint::Fill(1),
        // One more column, so the hints never touch the summary.
        Constraint::Length(summary.width() as u16 + 1),
    ])
    .areas(area);
    frame.render_widget(fitting_key_hints(&keys, left.width), left);
    frame.render_widget(Paragraph::new(summary).alignment(Alignment::Right), right);
}

/// The key hints of the disk tab's footer, most useful first: those that
/// do not fit are left out from the end.
fn disk_keys(browser: &Browser, has_tabs: bool) -> Vec<(&'static str, &'static str)> {
    if browser.extensions_focused {
        return vec![
            ("↑↓", tr!("highlight")),
            ("e/enter", tr!("folders")),
            ("esc", tr!("clear")),
            ("←→", tr!("up/open")),
            ("q", tr!("quit")),
        ];
    }
    let mut keys = vec![
        ("↑↓", tr!("move")),
        ("←→", tr!("up/open")),
        ("a", tr!("size mode")),
        ("space", tr!("mark")),
    ];
    // Moving to the trash and rescanning wait for the scan to finish.
    if !browser.is_scanning() && !browser.is_rescanning() {
        keys.push((
            "d",
            match browser.delete {
                DeleteMethod::Trash => tr!("trash"),
                DeleteMethod::Permanent => tr!("delete"),
            },
        ));
        keys.push(("r/R", tr!("rescan")));
    }
    keys.push(("e", tr!("exts")));
    if browser.highlight.is_some() {
        keys.push(("esc", tr!("clear highlight")));
    }
    if has_tabs {
        keys.push(("⇥", "docker"));
    }
    keys.push(("s", tr!("settings")));
    keys.push(("q", tr!("quit")));
    keys.insert(0, ("F1", tr!("help")));
    keys
}

/// What a scan found so far, for the footer while it runs, with a
/// progress bar when what it will find is known beforehand: `found` is
/// what it found on disk so far.
fn scan_progress(job: &ScanJob, what: &str, found: u64) -> Line<'static> {
    let elapsed = job.started.elapsed();
    let progress = &job.progress;
    let entries = progress.files.load(Ordering::Relaxed) + progress.dirs.load(Ordering::Relaxed);
    let mut spans = vec![Span::raw(format!("{} {what}: ", spinner(elapsed)))];
    if let Some(fraction) = job.fraction(found) {
        // The bar's empty part shows on a grey background.
        spans.push(Span::raw(bar(fraction, 12)).on_dark_gray());
        spans.push(Span::raw(format!(" ~{:.0}% · ", fraction * 100.0)));
    }
    spans.push(Span::raw(tr!(
        "{} entries · {}s · {} errors ",
        human_count(entries),
        decimal(elapsed.as_secs_f64(), 1),
        human_count(job.errors()),
    )));
    Line::from(spans).yellow()
}

/// Draws the open dialog, if any, centred over the screen.
fn render_overlay(frame: &mut Frame, browser: &mut Browser) {
    let text_width = dialog_text_width(frame.area());
    let lines = match &browser.overlay {
        Some(Overlay::ConfirmTrash { items, .. }) => trash_lines(browser, items, text_width),
        Some(Overlay::Trashing(job)) => {
            let done = job.done();
            let progress = match job.items.len() {
                1 => String::new(),
                total => tr!(" {} of {}", (done + 1).min(total), total),
            };
            let current = job.items.get(done).or(job.items.last());
            let path = current.map_or_else(String::new, |item| item.path.display().to_string());
            let doing = match job.method {
                DeleteMethod::Trash => tr!("Moving to the trash"),
                DeleteMethod::Permanent => tr!("Deleting"),
            };
            let lines = vec![
                Line::from(format!(
                    "{} {doing}…{progress}",
                    spinner(job.started.elapsed())
                ))
                .bold(),
                Line::default(),
                Line::from(truncate_left(&path, text_width)),
            ];
            render_dialog(frame, delete_title(job.method), lines);
            return;
        }
        None => return,
    };
    let method = browser.delete;
    if let Some(Overlay::ConfirmTrash { question, .. }) = &mut browser.overlay {
        let confirm = match method {
            DeleteMethod::Trash => tr!("Move to trash"),
            DeleteMethod::Permanent => tr!("Delete"),
        };
        render_question(frame, delete_title(method), lines, question, confirm);
    }
}

/// The title of the dialogs that move entries to the trash or delete them.
fn delete_title(method: DeleteMethod) -> &'static str {
    match method {
        DeleteMethod::Trash => tr!("Move to trash"),
        DeleteMethod::Permanent => tr!("Delete permanently"),
    }
}

/// Most paths listed when several entries go to the trash.
const DIALOG_PATHS: usize = 5;

/// What the trash confirmation says about `items`.
fn trash_lines(browser: &Browser, items: &[TrashItem], text_width: usize) -> Vec<Line<'static>> {
    let permanent = browser.delete == DeleteMethod::Permanent;
    let note = if permanent {
        Line::from(tr!("This cannot be undone: nothing goes to the trash."))
            .red()
            .bold()
    } else {
        Line::from(tr!("Disk space is freed when the trash is emptied.")).dim()
    };
    if let [item] = items {
        let node = browser.tree.node(item.id);
        let size = human_size(node.size(browser.mode));
        let (question, details) = match (node.is_dir(), permanent) {
            (true, true) => (tr!("Delete this folder permanently?"), None),
            (true, false) => (tr!("Move this folder to the trash?"), None),
            (false, true) => (tr!("Delete this file permanently?"), Some(size.clone())),
            (false, false) => (tr!("Move this file to the trash?"), Some(size.clone())),
        };
        let details =
            details.unwrap_or_else(|| tr!("{} · {} files", size, human_count(node.files)));
        return vec![
            Line::from(question).bold(),
            Line::default(),
            Line::from(truncate_left(&item.path.display().to_string(), text_width)),
            Line::from(details).dim(),
            Line::default(),
            note,
        ];
    }

    let mut lines = vec![
        Line::from(if permanent {
            tr!("Delete {} marked items permanently?", items.len())
        } else {
            tr!("Move {} marked items to the trash?", items.len())
        })
        .bold(),
        Line::default(),
    ];
    for item in items.iter().take(DIALOG_PATHS) {
        lines.push(Line::from(truncate_left(
            &item.path.display().to_string(),
            text_width,
        )));
    }
    if items.len() > DIALOG_PATHS {
        lines.push(Line::from(tr!("and {} more", items.len() - DIALOG_PATHS)).dim());
    }
    let size: u64 = items
        .iter()
        .map(|item| browser.tree.node(item.id).size(browser.mode))
        .sum();
    let files: u64 = items
        .iter()
        .map(|item| browser.tree.node(item.id).files)
        .sum();
    lines.extend([
        Line::from(tr!(
            "{} · {} files in all",
            human_size(size),
            human_count(files)
        ))
        .dim(),
        Line::default(),
        note,
    ]);
    lines
}

const DIALOG_MAX_WIDTH: u16 = 76;

/// Columns available for text in a dialog: borders and padding take two
/// columns on each side.
fn dialog_text_width(screen: Rect) -> usize {
    screen
        .width
        .saturating_sub(4)
        .min(DIALOG_MAX_WIDTH)
        .saturating_sub(4) as usize
}

/// Draws a dialog box holding `lines`, centred over the whole screen, and
/// returns where it is.
fn render_dialog(frame: &mut Frame, title: &str, lines: Vec<Line>) -> Rect {
    let width = frame.area().width.saturating_sub(4).min(DIALOG_MAX_WIDTH);
    // Two rows of border and two of padding around the text.
    let area = centered(frame.area(), width, lines.len() as u16 + 4);
    let block = Block::bordered()
        .title(format!(" {title} "))
        .border_style(Style::new().fg(Color::Yellow))
        .padding(Padding::uniform(1));
    frame.render_widget(Clear, area);
    frame.render_widget(Paragraph::new(lines).block(block), area);
    area
}

/// The first text row and column of a dialog drawn at `area`: inside its
/// border and padding.
fn dialog_text_origin(area: Rect) -> (u16, u16) {
    (area.x + 2, area.y + 2)
}

/// Draws a confirmation: `lines`, then the confirm and cancel buttons with
/// the focused one highlighted, and records where the buttons are for the
/// mouse. Returns the dialog's area.
fn render_question(
    frame: &mut Frame,
    title: &str,
    mut lines: Vec<Line<'static>>,
    question: &mut Question,
    confirm: &str,
) -> Rect {
    let (buttons, answers) = button_line(question.focus, confirm);
    let widths: Vec<usize> = buttons.spans.iter().map(Span::width).collect();
    lines.push(Line::default());
    lines.push(buttons);
    let button_row = (lines.len() - 1) as u16;
    let area = render_dialog(frame, title, lines);

    let (x, y) = dialog_text_origin(area);
    // A screen too small to show the buttons leaves nothing to click.
    question.buttons = if y + button_row < area.bottom().saturating_sub(2) {
        let row = Rect::new(x, y + button_row, area.width.saturating_sub(4), 1);
        layout_hitboxes(row, &widths)
            .into_iter()
            .zip(answers)
            .filter_map(|(area, answer)| Some((area, answer?)))
            .collect()
    } else {
        Vec::new()
    };
    area
}

/// `[ Remove ]  [ Cancel ]` with the focused button highlighted, and the
/// answer each span gives when clicked.
fn button_line(focus: Answer, confirm: &str) -> (Line<'static>, Vec<Option<Answer>>) {
    let button = |label: &str, answer: Answer| {
        let text = format!("[ {label} ]");
        if answer == focus {
            Span::styled(text, Style::new().fg(Color::Black).bg(Color::Yellow).bold())
        } else {
            Span::raw(text)
        }
    };
    let spans = vec![
        button(confirm, Answer::Confirm),
        Span::raw("  "),
        button(tr!("Cancel"), Answer::Cancel),
        Span::raw(tr!("   enter chooses · ⇥ switch")).dim(),
    ];
    let answers = vec![Some(Answer::Confirm), None, Some(Answer::Cancel), None];
    (Line::from(spans), answers)
}

/// A footer line reporting how the last action went.
fn status_line(status: &Status) -> Line<'static> {
    match status {
        Status::Info(text) => Line::from(format!(" ✓ {text}")).green(),
        Status::Error(text) => Line::from(format!(" ✗ {text}")).red().bold(),
    }
}

fn key_hint(key: &str) -> Span<'static> {
    Span::raw(format!(" {key} ")).reversed()
}

/// A footer line of `key action` pairs.
fn key_hints(keys: &[(&str, &str)]) -> Line<'static> {
    let mut spans = Vec::new();
    for (i, (key, action)) in keys.iter().enumerate() {
        // Two spaces between hints, none after the last one.
        let gap = if i + 1 < keys.len() { "  " } else { "" };
        spans.push(key_hint(key));
        spans.push(Span::raw(format!(" {action}{gap}")));
    }
    Line::from(spans)
}

/// The hints of the first `keys` that fit whole in `width` columns: on a
/// narrow screen the last ones are left out rather than cut.
fn fitting_key_hints(keys: &[(&str, &str)], width: u16) -> Line<'static> {
    (0..=keys.len())
        .rev()
        .map(|n| key_hints(&keys[..n]))
        .find(|line| line.width() <= usize::from(width))
        .unwrap_or_default()
}

/// The rows of a table drawn in `inner`, below its one-line column headers.
fn rows_below_header(inner: Rect) -> Rect {
    Rect {
        y: inner.y.saturating_add(1),
        height: inner.height.saturating_sub(1),
        ..inner
    }
}

/// Lays out spans of the given `widths` left to right from `area`'s left
/// edge, and returns the cells each one covers, clipped to `area`.
fn layout_hitboxes(area: Rect, widths: &[usize]) -> Vec<Rect> {
    let mut x = area.x;
    widths
        .iter()
        .map(|&width| {
            let start = x.min(area.right());
            x = x.saturating_add(u16::try_from(width).unwrap_or(u16::MAX));
            let end = x.min(area.right());
            Rect::new(start, area.y, end - start, area.height.min(1))
        })
        .collect()
}

/// New offset of a scrolling list so that row `selected` is visible in a
/// window of `height` rows that currently starts at `offset`.
fn scroll_into_view(selected: usize, offset: usize, height: usize) -> usize {
    if selected < offset {
        selected
    } else if height > 0 && selected >= offset + height {
        selected + 1 - height
    } else {
        offset
    }
}

/// A `width` × `height` rectangle in the middle of `area`, shrunk to fit.
fn centered(area: Rect, width: u16, height: u16) -> Rect {
    let (width, height) = (width.min(area.width), height.min(area.height));
    Rect {
        x: area.x + (area.width - width) / 2,
        y: area.y + (area.height - height) / 2,
        width,
        height,
    }
}

/// Shortens `text` to at most `max` characters by cutting its beginning,
/// so the end of a long path (the file name) stays visible.
/// `text` followed by spaces up to `width` characters; a longer text is
/// left as it is.
fn pad_right(text: &str, width: usize) -> String {
    let len = text.chars().count();
    format!("{text}{}", " ".repeat(width.saturating_sub(len)))
}

fn truncate_left(text: &str, max: usize) -> String {
    let len = text.chars().count();
    if len <= max {
        return text.to_owned();
    }
    let keep = max.saturating_sub(1);
    let tail: String = text.chars().skip(len - keep).collect();
    format!("…{tail}")
}

/// A horizontal bar `width` cells wide, filled to `fraction` with 1/8-cell precision.
fn bar(fraction: f64, width: usize) -> String {
    const PARTIAL: [char; 8] = [' ', '▏', '▎', '▍', '▌', '▋', '▊', '▉'];
    let eighths = (fraction.clamp(0.0, 1.0) * (width * 8) as f64).round() as usize;
    let (full, rest) = (eighths / 8, eighths % 8);
    let mut out = "█".repeat(full);
    if full < width {
        out.push(PARTIAL[rest]);
        out.extend(std::iter::repeat_n(' ', width - full - 1));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{
        Answer, bar, button_line, centered, fitting_key_hints, layout_hitboxes, rows_below_header,
        scroll_into_view, truncate_left,
    };
    use ratatui::layout::Rect;

    #[test]
    fn bars() {
        assert_eq!(bar(0.0, 4), "    ");
        assert_eq!(bar(1.0, 4), "████");
        assert_eq!(bar(0.5, 4), "██  ");
        assert_eq!(bar(0.5 + 1.0 / 32.0, 4), "██▏ ");
        assert_eq!(bar(2.0, 4), "████");
    }

    #[test]
    fn left_truncation_keeps_the_end() {
        assert_eq!(truncate_left("/a/b/file.txt", 20), "/a/b/file.txt");
        assert_eq!(truncate_left("/very/long/path/file.txt", 10), "…/file.txt");
        assert_eq!(
            truncate_left("/very/long/path/file.txt", 10)
                .chars()
                .count(),
            10
        );
        assert_eq!(truncate_left("abc", 0), "…");
    }

    #[test]
    fn scrolling_keeps_the_selection_visible() {
        assert_eq!(scroll_into_view(0, 0, 10), 0);
        assert_eq!(scroll_into_view(9, 0, 10), 0);
        assert_eq!(scroll_into_view(10, 0, 10), 1);
        assert_eq!(scroll_into_view(3, 5, 10), 3);
        assert_eq!(scroll_into_view(50, 5, 10), 41);
        assert_eq!(scroll_into_view(7, 5, 0), 5);
    }

    #[test]
    fn hitboxes_follow_span_widths_and_clip() {
        let area = Rect::new(5, 0, 10, 1);
        assert_eq!(
            layout_hitboxes(area, &[3, 4, 6, 2]),
            [
                Rect::new(5, 0, 3, 1),
                Rect::new(8, 0, 4, 1),
                Rect::new(12, 0, 3, 1),
                Rect::new(15, 0, 0, 1),
            ]
        );
    }

    #[test]
    fn buttons_highlight_the_focus() {
        let (line, answers) = button_line(Answer::Confirm, "Remove");
        let text: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
        assert!(text.starts_with("[ Remove ]  [ Cancel ]"));
        assert_eq!(answers[0], Some(Answer::Confirm));
        assert_eq!(answers[2], Some(Answer::Cancel));
        assert_ne!(line.spans[0].style, line.spans[2].style);
        let (line, _) = button_line(Answer::Cancel, "Remove");
        assert_eq!(line.spans[0].style, ratatui::style::Style::default());
    }

    #[test]
    fn key_hints_that_do_not_fit_are_left_out_whole() {
        let keys = [("a", "size mode"), ("r/R", "rescan"), ("q", "quit")];
        let width = |n: u16| fitting_key_hints(&keys, n).width();
        assert_eq!(width(100), 15 + 14 + 8);
        assert_eq!(width(36), 15 + 12, "without the gap after the last one");
        assert_eq!(width(13), 13);
        assert_eq!(width(12), 0);
    }

    #[test]
    fn table_rows_skip_the_header() {
        assert_eq!(
            rows_below_header(Rect::new(1, 1, 20, 10)),
            Rect::new(1, 2, 20, 9)
        );
        assert_eq!(rows_below_header(Rect::new(1, 1, 20, 0)).height, 0);
    }

    #[test]
    fn centering_fits_inside_the_area() {
        let area = Rect::new(0, 0, 100, 40);
        assert_eq!(centered(area, 20, 10), Rect::new(40, 15, 20, 10));
        assert_eq!(centered(area, 200, 50), area);
    }
}
