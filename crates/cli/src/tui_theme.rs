use ratatui::{
    Frame,
    layout::{Alignment, Constraint, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, BorderType, Padding, Paragraph, Wrap},
};

pub const ACCENT: Color = Color::Cyan;
pub const ACTIVE: Color = Color::Green;
pub const WARNING: Color = Color::Yellow;
pub const ERROR: Color = Color::Red;
pub const MUTED: Color = Color::DarkGray;
pub const SELECTED_BG: Color = Color::Indexed(237);
const CODE_BG: Color = Color::Indexed(235);

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Info,
    Success,
    Warning,
    Error,
}

pub fn accent_bold() -> Style {
    Style::default().fg(ACCENT).add_modifier(Modifier::BOLD)
}

pub fn muted() -> Style {
    Style::default().fg(MUTED)
}

pub fn label() -> Style {
    Style::default()
        .fg(Color::Gray)
        .add_modifier(Modifier::BOLD)
}

pub fn selected_row() -> Style {
    Style::default().bg(SELECTED_BG)
}

pub fn inline_code() -> Style {
    Style::default().fg(Color::LightYellow)
}

pub fn code_block() -> Style {
    Style::default().fg(Color::Gray).bg(CODE_BG)
}

pub fn spinner(frame: u64) -> &'static str {
    const FRAMES: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
    FRAMES[(frame % FRAMES.len() as u64) as usize]
}

pub fn panel(title: &str, detail: Option<&str>, focused: bool) -> Block<'static> {
    let border = if focused { ACCENT } else { MUTED };
    let title_style = if focused {
        accent_bold()
    } else {
        Style::default()
            .fg(Color::Gray)
            .add_modifier(Modifier::BOLD)
    };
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
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(border))
        .padding(Padding::horizontal(1))
        .title(Line::from(spans))
}

pub fn hint_bar(items: &[(&str, &str)]) -> Line<'static> {
    let mut spans = Vec::new();
    for (index, (key, action)) in items.iter().enumerate() {
        if index > 0 {
            spans.push(Span::raw("  "));
        }
        spans.push(Span::styled(
            format!(" {key} "),
            Style::default()
                .fg(Color::Black)
                .bg(ACCENT)
                .add_modifier(Modifier::BOLD),
        ));
        spans.push(Span::raw(" "));
        spans.push(Span::styled(
            (*action).to_owned(),
            Style::default().fg(Color::Gray),
        ));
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
