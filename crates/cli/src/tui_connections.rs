use accordcode_domain::{
    AccordError, ApiProtocol, ClientProfile, ConnectionId, ConnectionProfile, ConnectionStore,
    Result, SecretValue,
};
use ratatui::{
    Frame,
    crossterm::event::{KeyCode, KeyEvent, KeyModifiers},
    layout::Rect,
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Clear, Paragraph, Wrap},
};
use zeroize::Zeroizing;

use crate::{
    connections::Store,
    terminal::clean_text,
    tui_theme::{self, Tone},
};

const PROTOCOLS: [(ApiProtocol, &str); 3] = [
    (
        ApiProtocol::OpenAiChatCompletions,
        "OpenAI Chat Completions",
    ),
    (ApiProtocol::AnthropicMessages, "Anthropic Messages"),
    (ApiProtocol::OpenAiResponses, "OpenAI Responses"),
];
const PROFILES: [(ClientProfile, &str); 4] = [
    (ClientProfile::Default, "Default"),
    (ClientProfile::ClaudeCode, "Claude Code"),
    (ClientProfile::Codex, "Codex"),
    (ClientProfile::OpenCode, "OpenCode"),
];
const FIELDS: [&str; 6] = [
    "Name",
    "Base URL",
    "Protocol",
    "Models",
    "Client profile",
    "API key",
];
const LABEL_WIDTH: usize = 18;
const FIELD_HELP: [&str; 6] = [
    "Name · shown in the connection list and status bar",
    "Base URL · absolute HTTPS endpoint (HTTP is allowed for localhost only)",
    "Protocol · API format for this endpoint (use ←/→ to change)",
    "Models · comma-separated; the first model becomes the default",
    "Client profile · compatibility rules (use ←/→ to change)",
    "API key · stored in the system keyring, never in connections.json",
];

fn field_help(index: usize, editing: bool) -> &'static str {
    match index {
        5 if editing => "API key · leave empty to keep the current key, or type to replace it",
        _ => FIELD_HELP[index],
    }
}

pub(crate) fn protocol_name(protocol: ApiProtocol) -> &'static str {
    match protocol {
        ApiProtocol::AnthropicMessages => "Anthropic Messages",
        ApiProtocol::OpenAiChatCompletions => "OpenAI Chat Completions",
        ApiProtocol::OpenAiResponses => "OpenAI Responses",
    }
}

pub(crate) fn profile_name(profile: ClientProfile) -> &'static str {
    match profile {
        ClientProfile::Default => "Default",
        ClientProfile::ClaudeCode => "Claude Code",
        ClientProfile::Codex => "Codex",
        ClientProfile::OpenCode => "OpenCode",
    }
}

pub struct Settings {
    selected: usize,
    message: String,
    screen: Screen,
}

enum Screen {
    List,
    Form(Box<Form>),
    Models(usize),
    Delete,
}

struct Form {
    previous: Option<ConnectionProfile>,
    name: String,
    url: String,
    protocol: usize,
    models: String,
    profile: usize,
    key: Zeroizing<String>,
    field: usize,
}

impl Form {
    fn new(previous: Option<ConnectionProfile>) -> Self {
        let mut form = Self {
            previous,
            name: String::new(),
            url: String::new(),
            protocol: 0,
            models: String::new(),
            profile: 0,
            key: Zeroizing::new(String::with_capacity(8191)),
            field: 0,
        };
        if let Some(profile) = &form.previous {
            form.name = profile.name.clone();
            form.url = profile.base_url.clone();
            form.models = profile.model_ids.join(", ");
            form.protocol = PROTOCOLS
                .iter()
                .position(|(id, _)| *id == profile.protocol)
                .unwrap_or_default();
            form.profile = PROFILES
                .iter()
                .position(|(id, _)| *id == profile.client_profile)
                .unwrap_or_default();
        }
        form
    }

    fn key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Tab | KeyCode::Down | KeyCode::Enter => {
                self.field = (self.field + 1) % 6;
            }
            KeyCode::BackTab | KeyCode::Up => {
                self.field = (self.field + 5) % 6;
            }
            KeyCode::Left | KeyCode::Right if matches!(self.field, 2 | 4) => {
                let (index, len) = if self.field == 2 {
                    (&mut self.protocol, PROTOCOLS.len())
                } else {
                    (&mut self.profile, PROFILES.len())
                };
                *index = (*index
                    + if key.code == KeyCode::Left {
                        len - 1
                    } else {
                        1
                    })
                    % len;
            }
            _ => {
                let text = match self.field {
                    0 => &mut self.name,
                    1 => &mut self.url,
                    3 => &mut self.models,
                    5 => &mut self.key,
                    _ => return,
                };
                match key.code {
                    KeyCode::Backspace => {
                        if self.field == 5 {
                            // Remove a byte without leaving the prior secret in spare capacity.
                            if let Some(last) = text.pop() {
                                text.push_str(&"\0".repeat(last.len_utf8()));
                                text.truncate(text.len() - last.len_utf8());
                            }
                        } else {
                            text.pop();
                        }
                    }
                    KeyCode::Char(ch) if !ch.is_control() && text.len() + ch.len_utf8() <= 8191 => {
                        text.push(ch)
                    }
                    _ => {}
                }
            }
        }
    }

    fn paste(&mut self, text: &str) {
        let field = match self.field {
            0 => &mut self.name,
            1 => &mut self.url,
            3 => &mut self.models,
            5 => &mut self.key,
            _ => return,
        };
        for ch in text.chars().filter(|ch| !ch.is_control()) {
            if field.len() + ch.len_utf8() > 8191 {
                break;
            }
            field.push(ch);
        }
    }

    fn save(&self, store: &Store) -> Result<(String, ConnectionId)> {
        let models = self
            .models
            .split(',')
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .map(str::to_owned)
            .collect();
        let key = if self.key.is_empty() {
            None
        } else {
            Some(SecretValue::from_bytes(self.key.as_bytes().to_vec())?)
        };
        let outcome = if let Some(mut profile) = self.previous.clone() {
            profile.name = self.name.trim().to_owned();
            profile.base_url = self.url.trim().to_owned();
            profile.protocol = PROTOCOLS[self.protocol].0;
            profile.client_profile = PROFILES[self.profile].0;
            profile.model_ids = models;
            store.save(&profile, key.as_ref())?
        } else {
            let outcome = store.create(
                self.name.trim().to_owned(),
                self.url.trim().to_owned(),
                PROTOCOLS[self.protocol].0,
                models,
                key.as_ref()
                    .ok_or_else(|| AccordError::invalid("Enter the API key"))?,
            )?;
            if PROFILES[self.profile].0 == ClientProfile::Default {
                outcome
            } else {
                let mut profile = outcome.profile;
                profile.client_profile = PROFILES[self.profile].0;
                store.save(&profile, None)?
            }
        };
        if store.selected_connection()?.is_none() {
            store.select_connection(&outcome.profile.id)?;
        }
        let message = if outcome.cleanup_pending {
            "Saved. Secret cleanup is pending.".to_owned()
        } else {
            "Connection saved".to_owned()
        };
        Ok((message, outcome.profile.id))
    }

    fn field_line(&self, index: usize, width: usize) -> (Line<'static>, Option<u16>) {
        let focused = index == self.field;
        let base = if focused {
            tui_theme::selected_row()
        } else {
            Style::default()
        };
        let label_style = if focused {
            tui_theme::accent_bold()
        } else {
            tui_theme::muted()
        };
        let marker_style = if focused {
            tui_theme::accent_bold()
        } else {
            tui_theme::muted()
        };
        let mut spans = vec![
            Span::styled(if focused { "❯ " } else { "  " }, marker_style),
            Span::styled(format!("{:<LABEL_WIDTH$}", FIELDS[index]), label_style),
        ];
        let mut cursor = None;
        match index {
            2 | 4 => {
                let current = if index == 2 {
                    PROTOCOLS[self.protocol].1
                } else {
                    PROFILES[self.profile].1
                };
                let arrow_style = if focused {
                    tui_theme::accent_bold()
                } else {
                    tui_theme::muted()
                };
                let value_style = if focused {
                    Style::default()
                        .fg(tui_theme::TEXT)
                        .add_modifier(Modifier::BOLD)
                } else {
                    tui_theme::text()
                };
                spans.push(Span::styled("‹ ", arrow_style));
                spans.push(Span::styled(current.to_owned(), value_style));
                spans.push(Span::styled(" ›", arrow_style));
            }
            _ => {
                let placeholder = match index {
                    0 => "e.g. Production",
                    1 => "https://api.example.com/v1",
                    3 => "model-one, model-two",
                    5 if self.previous.is_some() => "(unchanged)",
                    _ => "(required)",
                };
                let value = match index {
                    0 => &self.name,
                    1 => &self.url,
                    3 => &self.models,
                    5 => self.key.as_str(),
                    _ => "",
                };
                let value_width = width.saturating_sub(2 + LABEL_WIDTH + 1);
                if value.is_empty() {
                    spans.push(Span::styled(placeholder.to_owned(), tui_theme::muted()));
                    cursor = Some(0);
                } else {
                    let (display, column) = text_view(value, index == 5, value_width);
                    let style = if focused {
                        Style::default()
                            .fg(tui_theme::TEXT)
                            .add_modifier(Modifier::BOLD)
                    } else {
                        tui_theme::text()
                    };
                    spans.push(Span::styled(display, style));
                    cursor = Some(column);
                }
            }
        }
        let line = tui_theme::pad_line(Line::from(spans).style(base), width, base);
        (line, cursor)
    }
}

fn char_width(ch: char) -> usize {
    Span::raw(ch.to_string()).width()
}

fn text_view(text: &str, masked: bool, max_width: usize) -> (String, u16) {
    if max_width == 0 {
        return (String::new(), 0);
    }
    if masked {
        let count = text.chars().count();
        let (display, column) = if count > max_width {
            (
                format!("…{}", "•".repeat(max_width.saturating_sub(1))),
                max_width,
            )
        } else {
            ("•".repeat(count), count)
        };
        return (display, u16::try_from(column).unwrap_or(u16::MAX));
    }
    let total: usize = text.chars().map(char_width).sum();
    if total <= max_width {
        return (text.to_owned(), u16::try_from(total).unwrap_or(u16::MAX));
    }
    let available = max_width.saturating_sub(1);
    let chars: Vec<char> = text.chars().collect();
    let mut width = 0;
    let mut start = chars.len();
    for (index, ch) in chars.iter().enumerate().rev() {
        let ch_width = char_width(*ch);
        if width + ch_width > available {
            break;
        }
        width += ch_width;
        start = index;
    }
    let mut display = String::from("…");
    display.extend(&chars[start..]);
    (display, u16::try_from(1 + width).unwrap_or(u16::MAX))
}

impl Settings {
    pub fn new() -> Self {
        Self {
            selected: 0,
            message: String::new(),
            screen: Screen::List,
        }
    }

    pub fn message(&self) -> &str {
        &self.message
    }

    pub fn message_tone(&self) -> Tone {
        if self.message.contains("pending") {
            Tone::Warning
        } else {
            Tone::Success
        }
    }

    pub fn clear_message(&mut self) {
        self.message.clear();
    }

    pub fn hints(&self) -> Line<'static> {
        match &self.screen {
            Screen::List => tui_theme::hint_bar(&[
                ("a", "add"),
                ("e", "edit"),
                ("m", "model"),
                ("enter", "use"),
                ("d", "delete"),
                ("esc", "chat"),
            ]),
            Screen::Form(_) => tui_theme::hint_bar(&[
                ("tab", "next field"),
                ("←/→", "change"),
                ("ctrl+s", "save"),
                ("esc", "cancel"),
            ]),
            Screen::Models(_) => tui_theme::hint_bar(&[
                ("↑/↓", "choose"),
                ("enter", "set default"),
                ("esc", "cancel"),
            ]),
            Screen::Delete => tui_theme::hint_bar(&[("y", "confirm delete"), ("esc", "cancel")]),
        }
    }

    pub fn render(&self, frame: &mut Frame<'_>, area: Rect, store: &Store) {
        let profiles = store.list().unwrap_or_default();
        let active = store.selected_connection().ok().flatten();
        match &self.screen {
            Screen::List => self.render_list(frame, area, &profiles, active.as_ref()),
            Screen::Form(form) => self.render_form(frame, area, form),
            Screen::Models(selected) => {
                self.render_models(frame, area, profiles.get(self.selected), *selected)
            }
            Screen::Delete => {
                self.render_list(frame, area, &profiles, active.as_ref());
                if let Some(profile) = profiles.get(self.selected) {
                    self.render_delete(frame, area, profile);
                }
            }
        }
    }

    fn render_list(
        &self,
        frame: &mut Frame<'_>,
        area: Rect,
        profiles: &[ConnectionProfile],
        active: Option<&accordcode_domain::ConnectionId>,
    ) {
        let column = tui_theme::column(area, 100);
        let inner = tui_theme::inset(column, 2, 1, 0);
        if inner.width == 0 || inner.height == 0 {
            return;
        }
        let detail = if profiles.is_empty() {
            "No saved connections".to_owned()
        } else if let Some(profile) =
            active.and_then(|id| profiles.iter().find(|profile| &profile.id == id))
        {
            format!(
                "{} saved · active {}",
                profiles.len(),
                clean_text(&profile.name)
            )
        } else {
            format!("{} saved · none active", profiles.len())
        };
        let title = Line::from(vec![
            Span::styled("Connections", tui_theme::label()),
            Span::styled(format!("  {detail}"), tui_theme::muted()),
        ]);
        frame.render_widget(
            Paragraph::new(title),
            Rect {
                x: inner.x,
                y: inner.y,
                width: inner.width,
                height: 1,
            },
        );
        if inner.height <= 2 {
            return;
        }
        let list_area = Rect {
            x: inner.x,
            y: inner.y + 2,
            width: inner.width,
            height: inner.height - 2,
        };
        if profiles.is_empty() {
            let lines = vec![
                Line::styled("◆", tui_theme::accent_bold()),
                Line::from(""),
                Line::styled("No connections yet", tui_theme::label()),
                Line::styled(
                    "Save an API endpoint to start chatting.",
                    tui_theme::muted(),
                ),
                Line::styled(
                    "API keys stay in the system keyring, never in connections.json.",
                    tui_theme::muted(),
                ),
                Line::from(""),
                tui_theme::hint_bar(&[("A", "add connection")]),
            ];
            tui_theme::centered(frame, list_area, lines);
            return;
        }
        let selected = self.selected.min(profiles.len().saturating_sub(1));
        let slot_height = 4usize;
        let visible = (usize::from(list_area.height).saturating_add(1) / slot_height).max(1);
        let start = selected.saturating_sub(visible - 1);
        let mut lines = Vec::new();
        for (offset, (index, profile)) in profiles
            .iter()
            .enumerate()
            .skip(start)
            .take(visible)
            .enumerate()
        {
            if offset > 0 {
                lines.push(Line::from(""));
            }
            lines.extend(connection_card(
                profile,
                active == Some(&profile.id),
                index == selected,
                usize::from(list_area.width),
            ));
        }
        frame.render_widget(Paragraph::new(lines), list_area);
    }

    fn render_form(&self, frame: &mut Frame<'_>, area: Rect, form: &Form) {
        let column = tui_theme::column(area, 100);
        let inner = tui_theme::inset(column, 2, 1, 0);
        if inner.width == 0 || inner.height == 0 {
            return;
        }
        let (title, detail) = match &form.previous {
            Some(profile) => ("Edit connection", format!("ID {}", profile.id.as_str())),
            None => ("Add connection", "New API endpoint".to_owned()),
        };
        let title_line = Line::from(vec![
            Span::styled(title, tui_theme::label()),
            Span::styled(format!("  {detail}"), tui_theme::muted()),
        ]);
        frame.render_widget(
            Paragraph::new(title_line),
            Rect {
                x: inner.x,
                y: inner.y,
                width: inner.width,
                height: 1,
            },
        );
        let compact = inner.height < 15;
        let help_style = tui_theme::muted();
        let help_line = Line::from(vec![
            Span::raw("  "),
            Span::styled(field_help(form.field, form.previous.is_some()), help_style),
        ]);
        if !compact {
            frame.render_widget(
                Paragraph::new(help_line.clone()),
                Rect {
                    x: inner.x,
                    y: inner.y + 1,
                    width: inner.width,
                    height: 1,
                },
            );
        }
        let (fields_y, spacing) = if compact {
            (inner.y + 1, 0)
        } else {
            (inner.y + 3, 1)
        };
        for index in 0..FIELDS.len() {
            let Some(row_offset) = u16::try_from(index * (1 + spacing)).ok() else {
                break;
            };
            let y = fields_y.saturating_add(row_offset);
            if y >= inner.bottom() {
                break;
            }
            let (line, cursor) = form.field_line(index, usize::from(inner.width));
            frame.render_widget(
                Paragraph::new(line),
                Rect {
                    x: inner.x,
                    y,
                    width: inner.width,
                    height: 1,
                },
            );
            if form.field == index
                && !matches!(index, 2 | 4)
                && let Some(column) = cursor
            {
                let x = inner
                    .x
                    .saturating_add(2 + u16::try_from(LABEL_WIDTH).unwrap_or(0))
                    .saturating_add(column);
                frame.set_cursor_position((x.min(inner.right().saturating_sub(1)), y));
            }
        }
        if compact {
            let tip_y = fields_y.saturating_add(u16::try_from(FIELDS.len()).unwrap_or(0) + 1);
            if tip_y < inner.bottom() {
                frame.render_widget(
                    Paragraph::new(help_line),
                    Rect {
                        x: inner.x,
                        y: tip_y,
                        width: inner.width,
                        height: 1,
                    },
                );
            }
        }
    }

    fn render_models(
        &self,
        frame: &mut Frame<'_>,
        area: Rect,
        profile: Option<&ConnectionProfile>,
        selected: usize,
    ) {
        let column = tui_theme::column(area, 100);
        let inner = tui_theme::inset(column, 2, 1, 0);
        if inner.width == 0 || inner.height == 0 {
            return;
        }
        let detail = profile.map_or_else(
            || "Unknown connection".to_owned(),
            |profile| clean_text(&profile.name),
        );
        let title_line = Line::from(vec![
            Span::styled("Default model", tui_theme::label()),
            Span::styled(format!("  {detail}"), tui_theme::muted()),
        ]);
        frame.render_widget(
            Paragraph::new(title_line),
            Rect {
                x: inner.x,
                y: inner.y,
                width: inner.width,
                height: 1,
            },
        );
        if inner.height <= 2 {
            return;
        }
        let list_area = Rect {
            x: inner.x,
            y: inner.y + 2,
            width: inner.width,
            height: inner.height - 2,
        };
        let Some(profile) = profile else {
            return;
        };
        if profile.model_ids.is_empty() {
            tui_theme::centered(
                frame,
                list_area,
                vec![Line::styled(
                    "This connection has no configured models.",
                    tui_theme::muted(),
                )],
            );
            return;
        }
        let selected = selected.min(profile.model_ids.len() - 1);
        let slot_height = 2usize;
        let visible = usize::from(list_area.height).div_ceil(slot_height).max(1);
        let start = selected.saturating_sub(visible - 1);
        let mut lines = Vec::new();
        for (offset, (index, model)) in profile
            .model_ids
            .iter()
            .enumerate()
            .skip(start)
            .take(visible)
            .enumerate()
        {
            if offset > 0 {
                lines.push(Line::from(""));
            }
            let chosen = index == selected;
            let base = if chosen {
                tui_theme::selected_row()
            } else {
                Style::default()
            };
            let mut spans = vec![
                Span::styled(
                    if chosen { "▌ " } else { "  " },
                    Style::default()
                        .fg(if chosen {
                            tui_theme::ACCENT
                        } else {
                            tui_theme::MUTED
                        })
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    if index == 0 { "● " } else { "○ " },
                    Style::default().fg(if index == 0 {
                        tui_theme::ACTIVE
                    } else {
                        tui_theme::MUTED
                    }),
                ),
                Span::styled(
                    clean_text(model),
                    Style::default()
                        .fg(tui_theme::TEXT)
                        .add_modifier(if chosen {
                            Modifier::BOLD
                        } else {
                            Modifier::empty()
                        }),
                ),
            ];
            if index == 0 {
                spans.push(Span::styled(
                    "  default",
                    Style::default().fg(tui_theme::ACTIVE),
                ));
            }
            let line = tui_theme::pad_line(
                Line::from(spans).style(base),
                usize::from(list_area.width),
                base,
            );
            lines.push(line);
        }
        frame.render_widget(Paragraph::new(lines), list_area);
    }

    fn render_delete(&self, frame: &mut Frame<'_>, area: Rect, profile: &ConnectionProfile) {
        let lines = vec![
            Line::from(vec![
                Span::raw("Delete "),
                Span::styled(
                    format!("\"{}\"?", clean_text(&profile.name)),
                    Style::default()
                        .fg(tui_theme::ERROR)
                        .add_modifier(Modifier::BOLD),
                ),
            ]),
            Line::styled(
                "Its API key will be removed from the system keyring.",
                tui_theme::muted(),
            ),
            Line::styled("This action cannot be undone.", tui_theme::muted()),
            Line::from(""),
            tui_theme::hint_bar(&[("y", "delete"), ("esc", "cancel")]),
        ];
        let needed = lines.iter().map(Line::width).max().unwrap_or(0) + 4;
        let width = u16::try_from(needed)
            .unwrap_or(u16::MAX)
            .max(38)
            .min(area.width.saturating_sub(4).max(1));
        let height = 7.min(area.height);
        if width == 0 || height == 0 {
            return;
        }
        let popup = Rect {
            x: area.x + area.width.saturating_sub(width) / 2,
            y: area.y + area.height.saturating_sub(height) / 2,
            width,
            height,
        };
        frame.render_widget(Clear, popup);
        let block = tui_theme::panel_styled(
            "Delete connection",
            None,
            tui_theme::ERROR,
            Style::default()
                .fg(tui_theme::ERROR)
                .add_modifier(Modifier::BOLD),
        );
        frame.render_widget(
            Paragraph::new(lines)
                .wrap(Wrap { trim: false })
                .block(block),
            popup,
        );
    }

    pub fn paste(&mut self, text: &str) {
        if let Screen::Form(form) = &mut self.screen {
            form.paste(text);
        }
    }

    pub fn key(&mut self, key: KeyEvent, store: &Store) -> Result<bool> {
        if key.code == KeyCode::Esc {
            if matches!(self.screen, Screen::List) {
                return Ok(true);
            }
            self.screen = Screen::List;
            self.message.clear();
            return Ok(false);
        }
        let profiles = store.list()?;
        self.selected = self.selected.min(profiles.len().saturating_sub(1));
        let current = profiles.get(self.selected);
        self.message.clear();
        match &mut self.screen {
            Screen::List => match key.code {
                KeyCode::Up => self.selected = self.selected.saturating_sub(1),
                KeyCode::Down => {
                    self.selected = (self.selected + 1).min(profiles.len().saturating_sub(1))
                }
                KeyCode::Char('a' | 'A') => {
                    self.screen = Screen::Form(Box::new(Form::new(None)));
                }
                _ => {
                    if let Some(profile) = current {
                        match key.code {
                            KeyCode::Enter => {
                                store.select_connection(&profile.id)?;
                                self.message = "Active connection changed".to_owned();
                            }
                            KeyCode::Char('e' | 'E') => {
                                self.screen =
                                    Screen::Form(Box::new(Form::new(Some(profile.clone()))));
                            }
                            KeyCode::Char('m' | 'M') => self.screen = Screen::Models(0),
                            KeyCode::Char('d' | 'D') => self.screen = Screen::Delete,
                            _ => {}
                        }
                    }
                }
            },
            Screen::Form(form) => {
                if (matches!(key.code, KeyCode::Char('s' | 'S'))
                    && key.modifiers.contains(KeyModifiers::CONTROL))
                    || (key.code == KeyCode::Enter && form.field == 5)
                {
                    let (message, id) = form.save(store)?;
                    self.message = message;
                    self.screen = Screen::List;
                    self.selected = store
                        .list()?
                        .iter()
                        .position(|profile| profile.id == id)
                        .unwrap_or(0);
                } else {
                    form.key(key);
                }
            }
            Screen::Models(selected) => {
                if let Some(profile) = current {
                    match key.code {
                        KeyCode::Up => *selected = selected.saturating_sub(1),
                        KeyCode::Down => {
                            *selected =
                                (*selected + 1).min(profile.model_ids.len().saturating_sub(1))
                        }
                        KeyCode::Enter if !profile.model_ids.is_empty() => {
                            let id = profile.id.clone();
                            let mut profile = profile.clone();
                            let selected_model = profile.model_ids.remove(*selected);
                            profile.model_ids.insert(0, selected_model);
                            let outcome = store.save(&profile, None)?;
                            self.message = if outcome.cleanup_pending {
                                "Model saved. Secret cleanup is pending."
                            } else {
                                "Model saved"
                            }
                            .to_owned();
                            self.screen = Screen::List;
                            self.selected = store
                                .list()?
                                .iter()
                                .position(|profile| profile.id == id)
                                .unwrap_or(0);
                        }
                        _ => {}
                    }
                }
            }
            Screen::Delete => {
                if matches!(key.code, KeyCode::Char('y' | 'Y'))
                    && let Some(profile) = current
                {
                    let result = store.delete(&profile.id);
                    self.screen = Screen::List;
                    if result.is_ok() {
                        self.selected = self.selected.min(profiles.len().saturating_sub(2));
                        self.message = "Connection deleted".to_owned();
                    }
                    result?;
                }
            }
        }
        Ok(false)
    }
}

fn connection_card(
    profile: &ConnectionProfile,
    active: bool,
    selected: bool,
    width: usize,
) -> Vec<Line<'static>> {
    let base = if selected {
        tui_theme::selected_row()
    } else {
        Style::default()
    };
    let primary = Style::default()
        .fg(tui_theme::TEXT)
        .add_modifier(Modifier::BOLD);
    let secondary = if selected {
        tui_theme::text()
    } else {
        tui_theme::muted()
    };
    let tertiary = tui_theme::muted();
    let first_model = profile
        .model_ids
        .first()
        .map_or_else(String::new, |model| clean_text(model));
    let model_summary = match profile.model_ids.len() {
        0 => "no models".to_owned(),
        1 => first_model,
        count => format!("{first_model} +{} more", count - 1),
    };
    let marker = if selected {
        Span::styled(
            "▌ ",
            Style::default()
                .fg(tui_theme::ACCENT)
                .add_modifier(Modifier::BOLD),
        )
    } else {
        Span::raw("  ")
    };
    let mut first = vec![
        marker,
        Span::styled(
            if active { "● " } else { "○ " },
            Style::default().fg(if active {
                tui_theme::ACTIVE
            } else {
                tui_theme::MUTED
            }),
        ),
        Span::styled(clean_text(&profile.name), primary),
    ];
    if active {
        first.push(Span::styled(
            "  active",
            Style::default()
                .fg(tui_theme::ACTIVE)
                .add_modifier(Modifier::BOLD),
        ));
    }
    let detail = format!(
        "{} · {} · {model_summary}",
        profile_name(profile.client_profile),
        protocol_name(profile.protocol),
    );
    let lines = vec![
        Line::from(first),
        Line::from(vec![Span::raw("    "), Span::styled(detail, secondary)]),
        Line::from(vec![
            Span::raw("    "),
            Span::styled(profile.id.as_str().to_owned(), tertiary),
        ]),
    ];
    lines
        .into_iter()
        .map(|line| tui_theme::pad_line(line.style(base), width, base))
        .collect()
}
