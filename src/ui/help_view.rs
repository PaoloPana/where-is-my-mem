//! The help dialog: the keys by section, scrolled when they do not fit.

use ratatui::Frame;
use ratatui::layout::Alignment;
use ratatui::style::{Color, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Clear, Padding, Paragraph};

use super::{DIALOG_MAX_WIDTH, centered, dialog_text_width};
use crate::app::{HelpDialog, HelpSection};
use crate::i18n::tr;

/// Width of the key column, so the actions line up.
const KEY_WIDTH: usize = 15;

pub(super) fn render(frame: &mut Frame, help: &mut HelpDialog) {
    let text_width = dialog_text_width(frame.area());
    let lines = help_lines(&help.sections, text_width);
    let screen = frame.area();
    let width = screen.width.saturating_sub(4).min(DIALOG_MAX_WIDTH);
    // Borders and padding take two rows above the text and two below.
    let height = (lines.len() as u16 + 4).min(screen.height.saturating_sub(2));
    let area = centered(screen, width, height);
    let visible = usize::from(height.saturating_sub(4)).max(1);
    help.height = visible;
    help.max_scroll = lines.len().saturating_sub(visible);
    help.scroll = help.scroll.min(help.max_scroll);

    let position = if help.max_scroll == 0 {
        tr!(" esc close ").to_owned()
    } else {
        let last = (help.scroll + visible).min(lines.len());
        tr!(
            " ↑↓ scroll · {}–{} of {} · esc close ",
            help.scroll + 1,
            last,
            lines.len()
        )
    };
    let block = Block::bordered()
        .title(tr!(" Help "))
        .title_bottom(Line::from(position).alignment(Alignment::Right))
        .border_style(Style::new().fg(Color::Yellow))
        .padding(Padding::uniform(1));
    frame.render_widget(Clear, area);
    frame.render_widget(
        Paragraph::new(lines)
            .block(block)
            .scroll((help.scroll.min(usize::from(u16::MAX)) as u16, 0)),
        area,
    );
}

/// A heading per section, then one line per key, cut to `width`.
fn help_lines(sections: &[HelpSection], width: usize) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    for (index, section) in sections.iter().enumerate() {
        if index > 0 {
            lines.push(Line::default());
        }
        lines.push(Line::from(section.title).bold().cyan());
        for (key, action) in &section.keys {
            let action_width = width.saturating_sub(KEY_WIDTH + 1);
            let action: String = action.chars().take(action_width).collect();
            lines.push(Line::from(vec![
                Span::raw(format!(" {key:<KEY_WIDTH$}")).yellow(),
                Span::raw(action),
            ]));
        }
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::Tab;
    use crate::i18n::{self, Language};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    #[test]
    fn every_line_fits_a_full_width_dialog() {
        let width = DIALOG_MAX_WIDTH as usize - 4;
        for language in Language::ALL {
            i18n::set_language(language);
            let sections = crate::app::HelpDialog::new(Tab::Disk, true).sections;
            for section in &sections {
                for (key, action) in &section.keys {
                    assert!(key.chars().count() < KEY_WIDTH, "{key}");
                    assert!(KEY_WIDTH + 1 + action.chars().count() <= width, "{action}");
                }
            }
        }
    }

    #[test]
    fn a_small_screen_scrolls_the_help() {
        let mut terminal = Terminal::new(TestBackend::new(80, 20)).unwrap();
        let mut help = HelpDialog::new(Tab::Disk, true);
        terminal.draw(|frame| render(frame, &mut help)).unwrap();
        assert_eq!(help.height, 14);
        assert!(help.max_scroll > 0);
        let screen = format!("{:?}", terminal.backend().buffer());
        assert!(screen.contains("Everywhere"));
        assert!(screen.contains("of "), "the position is shown");

        help.scroll = usize::MAX;
        terminal.draw(|frame| render(frame, &mut help)).unwrap();
        assert_eq!(help.scroll, help.max_scroll, "kept within the text");
        let screen = format!("{:?}", terminal.backend().buffer());
        assert!(screen.contains("wheel"), "the last line shows at the end");
    }
}
