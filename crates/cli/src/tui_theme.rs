use ratatui::{
    Frame,
    layout::{Alignment, Constraint, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, BorderType, Padding, Paragraph, Wrap},
};

#[test]
fn preserves_distinct_theme_colors() {
    assert_ne!(
        WARNING, INLINE_CODE,
        "warning and inline code need distinct palette entries"
    );
}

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
const INLINE_CODE: Color = Color::Rgb(229, 192, 124);

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

#[derive(Clone, Default)]
pub struct Preferences {
    colors: Vec<(Color, Color)>,
    keys: Vec<(KeyEvent, KeyEvent)>,
    labels: Vec<(String, String)>,
}

#[derive(serde::Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct Document {
    theme: Option<String>,
    colors: std::collections::BTreeMap<String, String>,
    keys: std::collections::BTreeMap<String, String>,
}

fn parse_key(value: &str) -> Result<KeyEvent, String> {
    let invalid = || {
        format!("Expected F4–F20, Alt+letter/digit or Ctrl+Shift+letter (except C, V, Q): {value}")
    };
    let mut modifiers = KeyModifiers::NONE;
    let lower = value.to_ascii_lowercase();
    let mut parts = lower.split('+');
    let token = parts.next_back().ok_or_else(invalid)?;
    for part in parts {
        let flag = match part {
            "ctrl" => KeyModifiers::CONTROL,
            "alt" => KeyModifiers::ALT,
            "shift" => KeyModifiers::SHIFT,
            _ => return Err(invalid()),
        };
        if modifiers.contains(flag) {
            return Err(invalid());
        }
        modifiers.insert(flag);
    }
    let code = if modifiers.is_empty() {
        KeyCode::F(
            token
                .strip_prefix('f')
                .and_then(|n| n.parse().ok())
                .filter(|n| (4..=20).contains(n))
                .ok_or_else(invalid)?,
        )
    } else {
        let ch = token.chars().next().ok_or_else(invalid)?;
        let allowed = modifiers == KeyModifiers::ALT && ch.is_ascii_alphanumeric()
            || modifiers == (KeyModifiers::CONTROL | KeyModifiers::SHIFT)
                && ch.is_ascii_alphabetic()
                && !matches!(ch, 'c' | 'q' | 'v');
        if token.len() != 1 || !allowed {
            return Err(invalid());
        }
        KeyCode::Char(ch)
    };
    Ok(KeyEvent::new(code, modifiers))
}

pub fn shortcut_label(key: KeyEvent) -> String {
    let mut label = String::new();
    if key.modifiers.contains(KeyModifiers::CONTROL) {
        label.push_str("Ctrl+");
    }
    if key.modifiers.contains(KeyModifiers::ALT) {
        label.push_str("Alt+");
    }
    if key.modifiers.contains(KeyModifiers::SHIFT) {
        label.push_str("Shift+");
    }
    label.push_str(match key.code {
        KeyCode::F(number) => return format!("{label}F{number}"),
        KeyCode::Esc => "Esc",
        KeyCode::Enter => "Enter",
        KeyCode::Tab => "Tab",
        KeyCode::BackTab => "Tab",
        KeyCode::Up => "↑",
        KeyCode::Down => "↓",
        KeyCode::Left => "←",
        KeyCode::Right => "→",
        KeyCode::Home => "Home",
        KeyCode::End => "End",
        KeyCode::PageUp => "PgUp",
        KeyCode::PageDown => "PgDn",
        KeyCode::Char(' ') => "Space",
        KeyCode::Char(ch) => return format!("{label}{}", ch.to_ascii_uppercase()),
        _ => "Key",
    });
    label
}

impl Preferences {
    pub fn load() -> crate::Result<Self> {
        let Some(path) = std::env::var_os("ACCORDCODE_UI") else {
            return Ok(Self::default());
        };
        let path = std::path::Path::new(&path);
        if !path.is_absolute()
            || !path
                .metadata()
                .is_ok_and(|m| m.is_file() && m.len() <= 65536)
        {
            return Err(crate::AccordError::invalid(
                "ACCORDCODE_UI requires an absolute JSON file path (max 64 KiB)",
            ));
        }
        let data = std::fs::read(path)
            .map_err(|_| crate::AccordError::invalid("Cannot read ACCORDCODE_UI"))?;
        Self::parse(&data).map_err(crate::AccordError::invalid)
    }

    fn parse(data: &[u8]) -> Result<Self, String> {
        let doc: Document =
            serde_json::from_slice(data).map_err(|e| format!("Invalid UI settings: {e}"))?;
        let mut prefs = Self::default();
        let rgb = |v: u32| Color::Rgb((v >> 16) as u8, (v >> 8) as u8, v as u8);
        match doc.theme.as_deref() {
            Some("light") => prefs.colors.extend([
                (Color::Reset, rgb(0xffffff)),
                (TEXT, rgb(0x182230)),
                (MUTED, rgb(0x475467)),
                (ACCENT, rgb(0x12469b)),
                (ACTIVE, rgb(0x006337)),
                (ERROR, rgb(0xa51230)),
                (WARNING, rgb(0x774500)),
                (BORDER, rgb(0x8290a3)),
                (INLINE_CODE, rgb(0x622884)),
                (SELECTED_BG, rgb(0xdce8ff)),
                (USER_BG, rgb(0xeaf1ff)),
                (CODE_BG, rgb(0xf1f4f8)),
                (Color::Rgb(24, 24, 28), rgb(0xffffff)),
                (Color::Rgb(64, 76, 104), rgb(0xbcd5ff)),
                (Color::Rgb(255, 166, 77), rgb(0x823700)),
                (Color::Rgb(255, 153, 85), rgb(0x823700)),
            ]),
            Some("dark") => prefs.colors.extend([
                (Color::Reset, rgb(0x12151c)),
                (MUTED, rgb(0xa4aec1)),
                (ERROR, rgb(0xff8590)),
            ]),
            None => {}
            _ => return Err("Expected theme: light or dark".into()),
        }
        for (role, value) in doc.colors {
            let from = match role.as_str() {
                "background" => Color::Reset,
                "selection" => Color::Rgb(64, 76, 104),
                "on_accent" => Color::Rgb(24, 24, 28),
                "accent" => ACCENT,
                "active" => ACTIVE,
                "warning" => WARNING,
                "error" => ERROR,
                "muted" => MUTED,
                "border" => BORDER,
                "text" => TEXT,
                "selected_bg" => SELECTED_BG,
                "user_bg" => USER_BG,
                "code_bg" => CODE_BG,
                "inline_code" => INLINE_CODE,
                _ => return Err(format!("Unknown UI color: {role}")),
            };
            let rgb = value
                .strip_prefix('#')
                .filter(|s| s.len() == 6 && s.bytes().all(|b| b.is_ascii_hexdigit()))
                .and_then(|s| u32::from_str_radix(s, 16).ok())
                .ok_or_else(|| format!("Expected #RRGGBB for {role}"))?;
            prefs.colors.retain(|(old, _)| *old != from);
            prefs.colors.push((
                from,
                Color::Rgb((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8),
            ));
        }
        for (action, value) in doc.keys {
            let from = parse_key(&value)?;
            if prefs.keys.iter().any(|(k, _)| *k == from) {
                return Err(format!("Duplicate shortcut: {value}"));
            }
            let to = match action.as_str() {
                "chat" => KeyEvent::new(KeyCode::F(1), KeyModifiers::NONE),
                "connections" => KeyEvent::new(KeyCode::F(2), KeyModifiers::NONE),
                "council" => KeyEvent::new(KeyCode::F(3), KeyModifiers::NONE),
                "actions" => KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL),
                "mode" => KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT),
                _ => return Err(format!("Unknown UI action: {action}")),
            };
            prefs.keys.push((from, to));
            prefs.labels.push((action, shortcut_label(from)));
        }
        Ok(prefs)
    }

    pub fn key(&self, key: KeyEvent) -> KeyEvent {
        self.keys
            .iter()
            .find(|(from, _)| *from == key)
            .map_or(key, |(_, to)| *to)
    }

    pub fn label(&self, action: &str, default: &str) -> String {
        self.labels
            .iter()
            .find(|(name, _)| name == action)
            .map_or_else(|| default.to_owned(), |(_, label)| label.clone())
    }

    pub fn apply(&self, buffer: &mut ratatui::buffer::Buffer) {
        if self.colors.is_empty() {
            return;
        }
        for cell in &mut buffer.content {
            if cell.fg == Color::Reset
                && self
                    .colors
                    .iter()
                    .any(|(old, _)| *old == Color::Reset || *old == TEXT)
            {
                cell.fg = TEXT;
            }
            for color in [&mut cell.fg, &mut cell.bg] {
                if let Some((_, new)) = self.colors.iter().find(|(old, _)| old == color) {
                    *color = *new;
                }
            }
        }
    }
}

#[test]
fn custom_ui_maps_colors_and_preserves_interrupt() {
    let prefs = Preferences::parse(br##"{"colors":{"accent":"#0102FF"},"keys":{"actions":"F6"}}"##)
        .unwrap();
    let mut buf = ratatui::buffer::Buffer::empty(Rect::new(0, 0, 1, 1));
    buf.content[0].fg = ACCENT;
    prefs.apply(&mut buf);
    assert_eq!(buf.content[0].fg, Color::Rgb(1, 2, 255));
    let stop = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
    assert_eq!(prefs.key(stop), stop);
    assert_eq!(
        prefs
            .key(KeyEvent::new(KeyCode::F(6), KeyModifiers::NONE))
            .code,
        KeyCode::Char('o')
    );
    for invalid in [
        r#"{"keys":{"actions":"F6","chat":"F6"}}"#,
        r#"{"keys":{"chat":"Ctrl+C"}}"#,
        r#"{"colors":{"accent":"bad"}}"#,
    ] {
        assert!(Preferences::parse(invalid.as_bytes()).is_err());
    }
}

#[test]
fn accepts_extended_shortcuts_and_formats_labels() {
    let prefs =
        Preferences::parse(br#"{"keys":{"actions":"Ctrl+Shift+O","mode":"F13","chat":"Alt+1"}}"#)
            .unwrap();
    assert_eq!(
        prefs.key(KeyEvent::new(
            KeyCode::Char('o'),
            KeyModifiers::CONTROL | KeyModifiers::SHIFT,
        )),
        KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL)
    );
    assert_eq!(
        shortcut_label(KeyEvent::new(KeyCode::F(13), KeyModifiers::NONE)),
        "F13"
    );
    assert_eq!(
        shortcut_label(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)),
        "Ctrl+C"
    );
}

#[test]
fn rejects_reserved_and_conflicting_shortcuts() {
    for invalid in [
        r#"{"keys":{"mode":"x"}}"#,
        r#"{"keys":{"mode":"Ctrl+Shift+C"}}"#,
        r#"{"keys":{"mode":"F1"}}"#,
        r#"{"keys":{"mode":"Ctrl+J"}}"#,
        r#"{"keys":{"actions":"Ctrl+C"}}"#,
        r#"{"keys":{"actions":"Esc"}}"#,
        r#"{"keys":{"actions":"Ctrl+Q"}}"#,
        r#"{"keys":{"actions":"F13","mode":"F13"}}"#,
    ] {
        assert!(Preferences::parse(invalid.as_bytes()).is_err(), "{invalid}");
    }
}

#[test]
fn palettes_have_readable_surfaces() {
    fn luminance(c: Color) -> f64 {
        let Color::Rgb(r, g, b) = c else {
            panic!("expected RGB")
        };
        let linear = |v: u8| {
            let x = f64::from(v) / 255.;
            if x <= 0.04045 {
                x / 12.92
            } else {
                ((x + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b)
    }
    for theme in ["light", "dark"] {
        let p = Preferences::parse(format!(r#"{{"theme":"{theme}"}}"#).as_bytes()).unwrap();
        for fg in [TEXT, MUTED, INLINE_CODE, ACTIVE, ERROR, WARNING, ACCENT] {
            for bg in [Color::Reset, CODE_BG, USER_BG, SELECTED_BG] {
                let mut buf = ratatui::buffer::Buffer::empty(Rect::new(0, 0, 1, 1));
                buf.content[0].fg = fg;
                buf.content[0].bg = bg;
                p.apply(&mut buf);
                let (a, b) = (luminance(buf.content[0].fg), luminance(buf.content[0].bg));
                assert!(
                    (a.max(b) + 0.05) / (a.min(b) + 0.05) >= 4.5,
                    "{theme} {fg:?} {bg:?}"
                );
            }
        }
    }
}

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
