use ratatui::{
    Frame,
    layout::{Alignment, Constraint, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, BorderType, Padding, Paragraph, Wrap},
};

pub const ACCENT: Color = Color::Rgb(222, 138, 104);
pub const ACTIVE: Color = Color::Rgb(139, 195, 158);
pub const WARNING: Color = Color::Rgb(229, 192, 123);
pub const ERROR: Color = Color::Rgb(224, 108, 117);
pub const MUTED: Color = Color::Rgb(125, 132, 148);
pub const BORDER: Color = Color::Rgb(58, 63, 75);
pub const TEXT: Color = Color::Rgb(226, 230, 238);
pub const SELECTED_BG: Color = Color::Rgb(42, 47, 58);
pub const USER_BG: Color = Color::Rgb(35, 39, 48);
const CODE_BG: Color = Color::Rgb(28, 31, 39);
const INLINE_CODE: Color = Color::Rgb(229, 192, 123);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Info,
    Success,
    Warning,
    Error,
}

pub fn text() -> Style {
    Style::default().fg(TEXT)
}

pub fn accent_bold() -> Style {
    Style::default().fg(ACCENT).add_modifier(Modifier::BOLD)
}

pub fn muted() -> Style {
    Style::default().fg(MUTED)
}

pub fn label() -> Style {
    Style::default().fg(TEXT).add_modifier(Modifier::BOLD)
}

pub fn selected_row() -> Style {
    Style::default().bg(SELECTED_BG)
}

pub fn inline_code() -> Style {
    Style::default().fg(INLINE_CODE)
}

pub fn code_block() -> Style {
    Style::default().fg(TEXT).bg(CODE_BG)
}

pub fn spinner(frame: u64) -> &'static str {
    const FRAMES: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
    FRAMES[(frame % FRAMES.len() as u64) as usize]
}

pub fn rule(width: usize) -> Line<'static> {
    Line::from(Span::styled("─".repeat(width), Style::default().fg(BORDER)))
}

/// Centered reading column used by the full-screen views.
pub fn column(area: Rect, max_width: u16) -> Rect {
    let width = area.width.min(max_width);
    Rect {
        x: area.x + area.width.saturating_sub(width) / 2,
        y: area.y,
        width,
        height: area.height,
    }
}

/// Inset a rectangle by a fixed horizontal margin and top margin.
pub fn inset(area: Rect, horizontal: u16, top: u16, bottom: u16) -> Rect {
    Rect {
        x: area.x.saturating_add(horizontal),
        y: area.y.saturating_add(top),
        width: area.width.saturating_sub(horizontal.saturating_mul(2)),
        height: area.height.saturating_sub(top.saturating_add(bottom)),
    }
}

pub fn panel(title: &str, detail: Option<&str>, focused: bool) -> Block<'static> {
    let border = if focused { ACCENT } else { BORDER };
    let title_style = if focused { accent_bold() } else { label() };
    panel_styled(title, detail, border, title_style)
}

pub fn panel_styled(
    title: &str,
    detail: Option<&str>,
    border: Color,
    title_style: Style,
) -> Block<'static> {
    let mut spans = vec![Span::styled(format!(" {title} "), title_style)];
    if let Some(detail) = detail.filter(|value| !value.is_empty()) {
        spans.push(Span::styled(format!("· {detail} "), muted()));
    }
    Block::bordered()
        .border_type(BorderType::Plain)
        .border_style(Style::default().fg(border))
        .padding(Padding::horizontal(1))
        .title(Line::from(spans))
}

pub fn hint_bar(items: &[(&str, &str)]) -> Line<'static> {
    let mut spans = Vec::new();
    for (index, (key, action)) in items.iter().enumerate() {
        if index > 0 {
            spans.push(Span::styled("  ·  ", muted()));
        }
        spans.push(Span::styled(
            (*key).to_owned(),
            Style::default().fg(TEXT).add_modifier(Modifier::BOLD),
        ));
        spans.push(Span::styled(format!(" {action}"), muted()));
    }
    Line::from(spans)
}

pub fn status_line(text: &str, tone: Tone) -> Line<'static> {
    let (marker, color) = match tone {
        Tone::Info => ("•", ACCENT),
        Tone::Success => ("✓", ACTIVE),
        Tone::Warning => ("!", WARNING),
        Tone::Error => ("✕", ERROR),
    };
    Line::from(vec![
        Span::styled(
            format!(" {marker} "),
            Style::default().fg(color).add_modifier(Modifier::BOLD),
        ),
        Span::styled(text.to_owned(), Style::default().fg(color)),
    ])
}

pub fn pad_line(mut line: Line<'static>, width: usize, style: Style) -> Line<'static> {
    let used = line.width();
    if used < width {
        line.spans
            .push(Span::styled(" ".repeat(width - used), style));
    }
    line
}

pub fn centered(frame: &mut Frame, area: Rect, lines: Vec<Line<'static>>) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let paragraph = Paragraph::new(lines)
        .alignment(Alignment::Center)
        .wrap(Wrap { trim: false });
    let height = u16::try_from(paragraph.line_count(area.width))
        .unwrap_or(u16::MAX)
        .min(area.height);
    let [_, middle, _] = Layout::vertical([
        Constraint::Fill(1),
        Constraint::Length(height),
        Constraint::Fill(1),
    ])
    .areas(area);
    frame.render_widget(paragraph, middle);
}
