//! The picker overlay (centered list with a query line, and a key
//! footer for the review picker) and the `:`
//! command prompt on the status row.

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, List, ListItem, ListState, Paragraph};

use crate::app::{App, ListArea};

/// Draw the open picker; returns its box and item list.
pub(super) fn draw(frame: &mut Frame, app: &App, area: Rect) -> Option<ListArea> {
    let p = app.picker()?;
    let width = area.width.saturating_sub(4).clamp(1, 80).min(area.width);
    let height = area.height.saturating_sub(2).clamp(1, 20).min(area.height);
    let rect = Rect::new(
        area.x + (area.width - width) / 2,
        area.y + (area.height - height) / 2,
        width,
        height,
    );
    frame.render_widget(Clear, rect);
    let pal = app.theme().palette;
    let base = Style::new().fg(pal.text).bg(pal.bg);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::new().fg(pal.muted))
        .title(format!(" {} ", p.title))
        .style(base);
    let inner = block.inner(rect);
    frame.render_widget(block, rect);
    let footer_h = u16::from(p.footer.is_some());
    let [query, list, footer] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(0),
        Constraint::Length(footer_h),
    ])
    .areas(inner);
    if let Some(f) = p.footer {
        frame.render_widget(Paragraph::new(f).style(base.fg(pal.muted)), footer);
    }
    let prefix = if p.prompting { "query: " } else { "> " };
    let q = format!("{prefix}{}", p.input);
    let x = query.x + Span::raw(q.as_str()).width() as u16;
    frame.render_widget(Paragraph::new(q).style(base.fg(pal.blue)), query);
    frame.set_cursor_position((x.min(query.right().saturating_sub(1)), query.y));
    let note = if p.loading {
        Some("Loading…")
    } else if p.prompting {
        Some("Enter sends the query to zk")
    } else if p.items.is_empty() {
        Some("No matches")
    } else {
        None
    };
    let mut hit = ListArea {
        pane: rect,
        items: Rect::default(),
        skip: 0,
    };
    if let Some(note) = note {
        frame.render_widget(Paragraph::new(note).style(base.fg(pal.muted)), list);
        return Some(hit);
    }
    let count = p.items.len();
    // Keep the last frame's offset until the selection leaves the viewport.
    // A short tail can leave blank rows below it.
    let mut off = app.layout().picker.map_or(0, |l| l.skip);
    let height = usize::from(list.height);
    if !list.is_empty() {
        off = off.min(count - 1);
        if p.selected < off {
            off = p.selected;
        } else if p.selected >= off + height {
            off = p.selected + 1 - height;
        }
        let end = off.saturating_add(height).min(count);
        let rows = p.items[off..end].iter().map(|it| {
            ListItem::new(Line::from(vec![
                Span::raw(it.label.clone()),
                Span::styled(format!("  {}", it.detail), base.fg(pal.muted)),
            ]))
        });
        let mut state = ListState::default().with_selected(Some(p.selected - off));
        frame.render_stateful_widget(
            List::new(rows)
                .style(base)
                .highlight_style(Style::new().bg(pal.cursor_bg).add_modifier(Modifier::BOLD)),
            list,
            &mut state,
        );
    }
    hit.skip = off;
    super::scrollbar::draw(frame, app, "picker", list, count, hit.skip);
    let shown = count.saturating_sub(hit.skip).min(list.height as usize) as u16;
    hit.items = Rect::new(list.x, list.y, list.width, shown);
    Some(hit)
}

/// The `:` prompt over the status line.
pub(super) fn draw_cmdline(frame: &mut Frame, app: &App, area: Rect) {
    let Some(prompt) = app.cmdline_prompt() else {
        return;
    };
    let pal = app.theme().palette;
    let x = area.x + Span::raw(prompt.as_str()).width() as u16;
    frame.render_widget(
        Paragraph::new(prompt).style(Style::new().fg(pal.text).bg(pal.bg)),
        area,
    );
    frame.set_cursor_position((x.min(area.right().saturating_sub(1)), area.y));
}
