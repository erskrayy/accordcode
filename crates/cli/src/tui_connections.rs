use std::cell::RefCell;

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
    config::{ConfigStore, format_headers, parse_headers_field},
    connections::Store,
    models,
    session::unix_seconds,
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
#[derive(Clone, Copy)]
struct Preset {
    name: &'static str,
    url: &'static str,
    protocol: ApiProtocol,
    profile: ClientProfile,
}

const PRESETS: [Preset; 7] = [
    Preset {
        name: "Custom",
        url: "",
        protocol: ApiProtocol::OpenAiChatCompletions,
        profile: ClientProfile::Default,
    },
    Preset {
        name: "OpenRouter",
        url: "https://openrouter.ai/api/v1",
        protocol: ApiProtocol::OpenAiChatCompletions,
        profile: ClientProfile::Default,
    },
    Preset {
        name: "DeepSeek",
        url: "https://api.deepseek.com",
        protocol: ApiProtocol::OpenAiChatCompletions,
        profile: ClientProfile::Default,
    },
    Preset {
        name: "Moonshot (Kimi)",
        url: "https://api.moonshot.ai/v1",
        protocol: ApiProtocol::OpenAiChatCompletions,
        profile: ClientProfile::Default,
    },
    Preset {
        name: "Anthropic",
        url: "https://api.anthropic.com/v1",
        protocol: ApiProtocol::AnthropicMessages,
        profile: ClientProfile::Default,
    },
    Preset {
        name: "OpenAI",
        url: "https://api.openai.com/v1",
        protocol: ApiProtocol::OpenAiChatCompletions,
        profile: ClientProfile::Default,
    },
    Preset {
        name: "Ollama (local)",
        url: "http://localhost:11434/v1",
        protocol: ApiProtocol::OpenAiChatCompletions,
        profile: ClientProfile::Default,
    },
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum FormField {
    Preset,
    Name,
    Url,
    Protocol,
    Models,
    Advanced,
    Profile,
    Headers,
    Key,
}

const LABEL_WIDTH: usize = 18;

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
    hits: RefCell<Vec<(Rect, SettingsHit)>>,
}

#[derive(Clone, Copy, Debug)]
enum SettingsHit {
    AddConnection,
    Connection(usize),
    Model(usize, usize),
    FormField(usize),
    DeleteConfirm,
    DeleteCancel,
}

enum Screen {
    List,
    Form(Box<Form>),
    Models(usize),
    Delete,
}

struct Form {
    previous: Option<ConnectionProfile>,
    preset: usize,
    name: String,
    url: String,
    protocol: usize,
    models: String,
    profile: usize,
    headers: String,
    key: Zeroizing<String>,
    field: usize,
    advanced_open: bool,
}

impl Form {
    fn new(previous: Option<ConnectionProfile>) -> Self {
        let mut form = Self {
            previous,
            preset: 0,
            name: String::new(),
            url: String::new(),
            protocol: 0,
            models: String::new(),
            profile: 0,
            headers: String::new(),
            key: Zeroizing::new(String::with_capacity(8191)),
            field: 0,
            advanced_open: false,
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
            form.headers = format_headers(&profile.headers);
        }
        form
    }

    fn field_count(&self) -> usize {
        (if self.previous.is_some() { 6 } else { 7 }) + if self.advanced_open { 2 } else { 0 }
    }

    fn field_at(&self, index: usize) -> Option<FormField> {
        const FIELDS: [FormField; 9] = [
            FormField::Preset,
            FormField::Name,
            FormField::Url,
            FormField::Protocol,
            FormField::Models,
            FormField::Key,
            FormField::Advanced,
            FormField::Profile,
            FormField::Headers,
        ];
        if index >= self.field_count() {
            return None;
        }
        FIELDS
            .get(index + usize::from(self.previous.is_some()))
            .copied()
    }

    fn current(&self) -> FormField {
        self.field_at(self.field).unwrap_or(FormField::Name)
    }

    fn is_key_field(&self) -> bool {
        self.current() == FormField::Key
    }

    fn label(&self, index: usize) -> &'static str {
        match self.field_at(index) {
            Some(FormField::Preset) => "Preset",
            Some(FormField::Name) => "Name",
            Some(FormField::Url) => "Base URL",
            Some(FormField::Protocol) => "Protocol",
            Some(FormField::Models) => "Models",
            Some(FormField::Advanced) => "Advanced settings",
            Some(FormField::Profile) => "Client profile",
            Some(FormField::Headers) => "Headers",
            Some(FormField::Key) => "API key",
            None => "",
        }
    }

    fn field_help(&self) -> &'static str {
        match self.current() {
            FormField::Preset => "Preset · quick-fill a provider URL and protocol (←/→ to choose)",
            FormField::Name => "Name · shown in the connection list and status bar",
            FormField::Url => {
                "Base URL · absolute HTTPS endpoint (HTTP is allowed for localhost only)"
            }
            FormField::Protocol => "Protocol · API format for this endpoint (use ←/→ to change)",
            FormField::Models => "Models · optional fallback; fetched from /models automatically",
            FormField::Advanced => "Advanced settings · click or press Enter to expand or collapse",
            FormField::Profile => "Client profile · client HTTP headers (use ←/→ to change)",
            FormField::Headers => "Headers · optional Name: Value; Name2: Value2 overrides",
            FormField::Key if self.previous.is_some() => {
                "API key · leave empty to keep the current key, or type to replace it"
            }
            FormField::Key => "API key · stored in the system keyring, never in connections.json",
        }
    }

    fn apply_preset(&mut self) {
        let preset = PRESETS[self.preset];
        if self.preset > 0 {
            self.url = preset.url.to_owned();
            self.protocol = PROTOCOLS
                .iter()
                .position(|(id, _)| *id == preset.protocol)
                .unwrap_or_default();
            self.profile = PROFILES
                .iter()
                .position(|(id, _)| *id == preset.profile)
                .unwrap_or_default();
            if self.name.is_empty() {
                self.name = preset.name.to_owned();
            }
        }
    }

    fn key(&mut self, key: KeyEvent) {
        let count = self.field_count();
        match key.code {
            KeyCode::Enter | KeyCode::Char(' ') if self.current() == FormField::Advanced => {
                self.advanced_open = !self.advanced_open;
            }
            KeyCode::Tab | KeyCode::Down | KeyCode::Enter => {
                self.field = (self.field + 1) % count;
            }
            KeyCode::BackTab | KeyCode::Up => {
                self.field = (self.field + count - 1) % count;
            }
            KeyCode::Left | KeyCode::Right => match self.current() {
                FormField::Preset => {
                    let delta = if key.code == KeyCode::Left {
                        PRESETS.len() - 1
                    } else {
                        1
                    };
                    self.preset = (self.preset + delta) % PRESETS.len();
                    self.apply_preset();
                }
                FormField::Protocol => {
                    let len = PROTOCOLS.len();
                    self.protocol = (self.protocol
                        + if key.code == KeyCode::Left {
                            len - 1
                        } else {
                            1
                        })
                        % len;
                }
                FormField::Profile => {
                    let len = PROFILES.len();
                    self.profile = (self.profile
                        + if key.code == KeyCode::Left {
                            len - 1
                        } else {
                            1
                        })
                        % len;
                }
                _ => {}
            },
            _ => {
                let is_key = self.current() == FormField::Key;
                let text = match self.current() {
                    FormField::Name => &mut self.name,
                    FormField::Url => &mut self.url,
                    FormField::Models => &mut self.models,
                    FormField::Headers => &mut self.headers,
                    FormField::Key => &mut self.key,
                    _ => return,
                };
                match key.code {
                    KeyCode::Backspace => {
                        if is_key {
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
        let field = match self.current() {
            FormField::Name => &mut self.name,
            FormField::Url => &mut self.url,
            FormField::Models => &mut self.models,
            FormField::Headers => &mut self.headers,
            FormField::Key => &mut self.key,
            _ => return,
        };
        for ch in text.chars().filter(|ch| !ch.is_control()) {
            if field.len() + ch.len_utf8() > 8191 {
                break;
            }
            field.push(ch);
        }
    }

    async fn save(
        &self,
        store: &Store,
        config_store: &ConfigStore,
    ) -> Result<(String, ConnectionId)> {
        let manual_models: Vec<String> = self
            .models
            .split(',')
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .map(str::to_owned)
            .collect();
        let headers = parse_headers_field(&self.headers)?;
        let key = if self.key.is_empty() {
            None
        } else {
            Some(SecretValue::from_bytes(self.key.as_bytes().to_vec())?)
        };
        let protocol = PROTOCOLS[self.protocol].0;
        let client_profile = PROFILES[self.profile].0;
        let mut config = config_store.load().unwrap_or_default();
        if let Some(mut profile) = self.previous.clone() {
            profile.name = self.name.trim().to_owned();
            profile.base_url = self.url.trim().to_owned();
            profile.protocol = protocol;
            profile.client_profile = client_profile;
            profile.headers = headers.clone();
            if let Some(key) = &key {
                match accordcode_gateway::fetch_models_with_key(
                    &profile.base_url,
                    protocol,
                    client_profile,
                    &headers,
                    key,
                )
                .await
                {
                    Ok(fetch) => {
                        models::apply_prices(&mut config, &fetch.models);
                        profile.model_ids = models::model_ids_with_preferred(
                            &fetch.models,
                            manual_models
                                .first()
                                .map(String::as_str)
                                .or_else(|| profile.model_ids.first().map(String::as_str)),
                        );
                        profile.model_cache = Some(accordcode_domain::ModelCache {
                            models: fetch.models,
                            fetched_at: unix_seconds(),
                        });
                    }
                    Err(error) => {
                        if error.message.contains("rejected")
                            || manual_models.is_empty() && profile.model_ids.is_empty()
                        {
                            return Err(error);
                        }
                        if !manual_models.is_empty() {
                            profile.model_ids = manual_models;
                        }
                    }
                }
            } else if !manual_models.is_empty() {
                profile.model_ids = manual_models;
            }
            let outcome = store.save(&profile, key.as_ref())?;
            let _ = config_store.save(&config);
            if store.selected_connection()?.is_none() {
                store.select_connection(&outcome.profile.id)?;
            }
            let message = if outcome.cleanup_pending {
                "Saved. Secret cleanup is pending.".to_owned()
            } else {
                "Connection saved".to_owned()
            };
            return Ok((message, outcome.profile.id));
        }
        let key = key
            .as_ref()
            .ok_or_else(|| AccordError::invalid("Enter the API key"))?;
        let mut cache = None;
        let final_models = match accordcode_gateway::fetch_models_with_key(
            self.url.trim(),
            protocol,
            client_profile,
            &headers,
            key,
        )
        .await
        {
            Ok(fetch) => {
                models::apply_prices(&mut config, &fetch.models);
                cache = Some(accordcode_domain::ModelCache {
                    models: fetch.models.clone(),
                    fetched_at: unix_seconds(),
                });
                models::model_ids_with_preferred(
                    &fetch.models,
                    manual_models.first().map(String::as_str),
                )
            }
            Err(error) => {
                if error.message.contains("rejected") || manual_models.is_empty() {
                    return Err(error);
                }
                manual_models
            }
        };
        let outcome = store.create(
            self.name.trim().to_owned(),
            self.url.trim().to_owned(),
            protocol,
            final_models,
            key,
        )?;
        let mut profile = outcome.profile;
        profile.client_profile = client_profile;
        profile.headers = headers;
        profile.model_cache = cache;
        let outcome = store.save(&profile, None)?;
        let _ = config_store.save(&config);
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
        let kind = self.field_at(index).unwrap_or(FormField::Name);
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
            Span::styled(format!("{:<LABEL_WIDTH$}", self.label(index)), label_style),
        ];
        let mut cursor = None;
        match kind {
            FormField::Advanced => {
                spans.push(Span::styled(
                    if self.advanced_open { "▾" } else { "▸" },
                    label_style,
                ));
            }
            FormField::Preset | FormField::Protocol | FormField::Profile => {
                let current = match kind {
                    FormField::Preset => PRESETS[self.preset].name,
                    FormField::Protocol => PROTOCOLS[self.protocol].1,
                    _ => PROFILES[self.profile].1,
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
                let placeholder = match kind {
                    FormField::Name => "e.g. Production",
                    FormField::Url => "https://api.example.com/v1",
                    FormField::Models => "auto from /models (manual fallback optional)",
                    FormField::Headers => "X-Custom: value; User-Agent: override",
                    FormField::Key if self.previous.is_some() => "(unchanged)",
                    FormField::Key => "(required)",
                    _ => "",
                };
                let value = match kind {
                    FormField::Name => self.name.as_str(),
                    FormField::Url => self.url.as_str(),
                    FormField::Models => self.models.as_str(),
                    FormField::Headers => self.headers.as_str(),
                    FormField::Key => self.key.as_str(),
                    _ => "",
                };
                let value_width = width.saturating_sub(2 + LABEL_WIDTH + 1);
                if value.is_empty() {
                    spans.push(Span::styled(placeholder.to_owned(), tui_theme::muted()));
                    cursor = Some(0);
                } else {
                    let (display, column) = text_view(value, kind == FormField::Key, value_width);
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
    let display = crate::tui::tui_layout::tail(text, max_width);
    let width = Span::raw(display.as_str()).width();
    (display, u16::try_from(width).unwrap_or(u16::MAX))
}

fn model_entries(profile: &ConnectionProfile) -> Vec<accordcode_domain::ModelInfo> {
    let mut list = models::cache_models(profile);
    if let Some(default_id) = profile.model_ids.first()
        && let Some(position) = list.iter().position(|model| &model.id == default_id)
    {
        let entry = list.remove(position);
        list.insert(0, entry);
    }
    list
}

impl Settings {
    pub fn new() -> Self {
        Self {
            selected: 0,
            message: String::new(),
            screen: Screen::List,
            hits: RefCell::new(Vec::new()),
        }
    }

    fn add_hit(&self, rect: Rect, hit: SettingsHit) {
        if rect.width > 0 && rect.height > 0 {
            self.hits.borrow_mut().push((rect, hit));
        }
    }

    pub fn click(&mut self, column: u16, row: u16, store: &Store) -> Result<bool> {
        let hit = self
            .hits
            .borrow()
            .iter()
            .rev()
            .find(|(rect, _)| {
                column >= rect.x
                    && column < rect.x.saturating_add(rect.width)
                    && row >= rect.y
                    && row < rect.y.saturating_add(rect.height)
            })
            .map(|(_, hit)| *hit);
        let Some(hit) = hit else {
            return Ok(false);
        };
        // A screen transition can happen before the next render. Never apply
        // hit regions left over from a different screen (especially deletion).
        let valid = matches!(
            (&self.screen, hit),
            (
                Screen::List,
                SettingsHit::AddConnection | SettingsHit::Connection(_)
            ) | (Screen::Models(_), SettingsHit::Model(_, _))
                | (Screen::Form(_), SettingsHit::FormField(_))
                | (
                    Screen::Delete,
                    SettingsHit::DeleteConfirm | SettingsHit::DeleteCancel
                )
        );
        if !valid {
            return Ok(false);
        }
        self.message.clear();
        match hit {
            SettingsHit::AddConnection => {
                self.screen = Screen::Form(Box::new(Form::new(None)));
            }
            SettingsHit::Connection(index) => {
                let profiles = store.list()?;
                if let Some(profile) = profiles.get(index) {
                    if self.selected == index {
                        store.select_connection(&profile.id)?;
                        self.message = "Active connection changed".to_owned();
                    }
                    self.selected = index;
                }
            }
            SettingsHit::Model(profile_index, model_index) => {
                let profiles = store.list()?;
                if let Some(profile) = profiles.get(profile_index) {
                    let entries = model_entries(profile);
                    if let Some(model) = entries.get(model_index) {
                        let id = profile.id.clone();
                        let chosen = model.id.clone();
                        let mut updated = profile.clone();
                        updated.model_ids.retain(|entry| entry != &chosen);
                        updated.model_ids.insert(0, chosen);
                        let outcome = store.save(&updated, None)?;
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
                }
            }
            SettingsHit::FormField(index) => {
                if let Screen::Form(form) = &mut self.screen {
                    form.field = index.min(form.field_count().saturating_sub(1));
                    if form.current() == FormField::Advanced {
                        form.advanced_open = !form.advanced_open;
                    }
                }
            }
            SettingsHit::DeleteConfirm => {
                if let Some(profile) = store.list()?.get(self.selected).cloned() {
                    store.delete(&profile.id)?;
                    self.screen = Screen::List;
                    self.selected = self.selected.min(store.list()?.len().saturating_sub(1));
                    self.message = "Connection deleted".to_owned();
                }
            }
            SettingsHit::DeleteCancel => {
                self.screen = Screen::List;
            }
        }
        Ok(true)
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

    pub fn hints(&self, width: u16) -> Line<'static> {
        let items: &[(&str, &str)] = match &self.screen {
            Screen::List => &[
                ("a", "add"),
                ("e", "edit"),
                ("m", "model"),
                ("t", "test"),
                ("ctrl+r", "refresh"),
                ("enter", "use"),
                ("d", "delete"),
                ("esc", "chat"),
            ],
            Screen::Form(_) => &[
                ("tab", "next field"),
                ("←/→", "change"),
                ("ctrl+s", "save"),
                ("esc", "cancel"),
            ],
            Screen::Models(_) => &[
                ("↑/↓", "choose"),
                ("enter", "set default"),
                ("ctrl+r", "refresh"),
                ("esc", "cancel"),
            ],
            Screen::Delete => &[("y", "confirm delete"), ("esc", "cancel")],
        };
        let mut hints = tui_theme::hint_bar(items);
        if hints.width() > usize::from(width) {
            let compact: &[(&str, &str)] = match self.screen {
                Screen::List => &[
                    ("esc", "chat"),
                    ("a", "add"),
                    ("enter", "use"),
                    ("e", "edit"),
                    ("m", "model"),
                    ("t", "test"),
                    ("ctrl+r", "refresh"),
                    ("d", "delete"),
                ],
                Screen::Form(_) => &[
                    ("esc", "cancel"),
                    ("ctrl+s", "save"),
                    ("tab", "next"),
                    ("←/→", "change"),
                ],
                Screen::Models(_) => &[
                    ("esc", "cancel"),
                    ("enter", "set"),
                    ("↑/↓", "choose"),
                    ("ctrl+r", "refresh"),
                ],
                Screen::Delete => &[("esc", "cancel"), ("y", "delete")],
            };
            hints = tui_theme::hint_bar(compact);
            // Each additional shortcut contributes a separator, key and label.
            while hints.width() > usize::from(width) {
                hints.spans.truncate(hints.spans.len().saturating_sub(3));
            }
        }
        hints
    }

    pub fn render(&self, frame: &mut Frame<'_>, area: Rect, store: &Store) {
        self.hits.borrow_mut().clear();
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
            let button = " Add connection (A) ";
            let button_width = u16::try_from(Span::raw(button).width()).unwrap_or(u16::MAX);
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
                Line::from(Span::styled(
                    button,
                    Style::default()
                        .bg(tui_theme::SELECTED_BG)
                        .fg(tui_theme::TEXT)
                        .add_modifier(Modifier::BOLD),
                )),
            ];
            let height = u16::try_from(
                Paragraph::new(lines.clone())
                    .wrap(Wrap { trim: false })
                    .line_count(list_area.width),
            )
            .unwrap_or(u16::MAX);
            if list_area.height >= height && list_area.width >= button_width {
                let top = list_area.y + list_area.height.saturating_sub(height) / 2;
                let y = top.saturating_add(height.saturating_sub(1));
                let x = list_area.x + list_area.width.saturating_sub(button_width) / 2;
                self.add_hit(
                    Rect {
                        x,
                        y,
                        width: button_width,
                        height: 1,
                    },
                    SettingsHit::AddConnection,
                );
            }
            tui_theme::centered(frame, list_area, lines);
            return;
        }
        let selected = self.selected.min(profiles.len().saturating_sub(1));
        let slot_height = 4usize;
        let visible = (usize::from(list_area.height).saturating_add(1) / slot_height).max(1);
        let start = selected.saturating_sub(visible - 1);
        let mut lines = Vec::new();
        let mut card_y = list_area.y;
        for (offset, (index, profile)) in profiles
            .iter()
            .enumerate()
            .skip(start)
            .take(visible)
            .enumerate()
        {
            if offset > 0 {
                lines.push(Line::from(""));
                card_y = card_y.saturating_add(1);
            }
            let height = 3u16.min(list_area.bottom().saturating_sub(card_y));
            self.add_hit(
                Rect {
                    x: list_area.x,
                    y: card_y,
                    width: list_area.width,
                    height,
                },
                SettingsHit::Connection(index),
            );
            card_y = card_y.saturating_add(3);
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
        let compact = inner.height < u16::try_from(2 + 2 * form.field_count()).unwrap_or(u16::MAX);
        let help_style = tui_theme::muted();
        let help_line = Line::from(vec![
            Span::raw("  "),
            Span::styled(form.field_help(), help_style),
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
        let visible = usize::from(inner.bottom().saturating_sub(fields_y)) / (1 + spacing);
        let first = form.field.saturating_add(1).saturating_sub(visible.max(1));
        for index in first..form.field_count() {
            let Some(row_offset) = u16::try_from((index - first) * (1 + spacing)).ok() else {
                break;
            };
            let y = fields_y.saturating_add(row_offset);
            if y >= inner.bottom() {
                break;
            }
            let (line, cursor) = form.field_line(index, usize::from(inner.width));
            self.add_hit(
                Rect {
                    x: inner.x,
                    y,
                    width: inner.width,
                    height: 1,
                },
                SettingsHit::FormField(index),
            );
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
            let tip_y = fields_y.saturating_add(u16::try_from(form.field_count()).unwrap_or(0) + 1);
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
        let entries = model_entries(profile);
        if entries.is_empty() {
            tui_theme::centered(
                frame,
                list_area,
                vec![Line::styled(
                    "This connection has no models. Press Ctrl+R to refresh.",
                    tui_theme::muted(),
                )],
            );
            return;
        }
        let default_id = profile.model_ids.first().map(String::as_str);
        let mut selected = selected.min(entries.len() - 1);
        if selected == 0
            && let Some(position) = entries
                .iter()
                .position(|model| Some(model.id.as_str()) == default_id)
        {
            selected = position;
        }
        let slot_height = 2usize;
        let visible = usize::from(list_area.height).div_ceil(slot_height).max(1);
        let start = selected.saturating_sub(visible - 1);
        let mut lines = Vec::new();
        let mut model_y = list_area.y;
        for (offset, (index, model)) in entries
            .iter()
            .enumerate()
            .skip(start)
            .take(visible)
            .enumerate()
        {
            if offset > 0 {
                lines.push(Line::from(""));
                model_y = model_y.saturating_add(1);
            }
            let height = 1u16.min(list_area.bottom().saturating_sub(model_y));
            self.add_hit(
                Rect {
                    x: list_area.x,
                    y: model_y,
                    width: list_area.width,
                    height,
                },
                SettingsHit::Model(self.selected, index),
            );
            model_y = model_y.saturating_add(1);
            let chosen = index == selected;
            let is_default = Some(model.id.as_str()) == default_id;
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
                    if is_default { "● " } else { "○ " },
                    Style::default().fg(if is_default {
                        tui_theme::ACTIVE
                    } else {
                        tui_theme::MUTED
                    }),
                ),
                Span::styled(
                    clean_text(&model.id),
                    Style::default()
                        .fg(tui_theme::TEXT)
                        .add_modifier(if chosen {
                            Modifier::BOLD
                        } else {
                            Modifier::empty()
                        }),
                ),
            ];
            if model.free {
                spans.push(Span::styled(
                    "  free",
                    Style::default()
                        .fg(tui_theme::ACTIVE)
                        .add_modifier(Modifier::BOLD),
                ));
            } else if let Some(price) = model.price_in {
                spans.push(Span::styled(format!("  in ${price}"), tui_theme::muted()));
            }
            if is_default {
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
        let compact = area.width < 60;
        let delete_label = if compact {
            "Delete (y)"
        } else {
            " Delete (y) "
        };
        let cancel_label = if compact {
            "Cancel (Esc)"
        } else {
            " Cancel (Esc) "
        };
        let lines = vec![
            Line::from(vec![
                Span::raw("Delete "),
                Span::styled(
                    format!(
                        "\"{}\"?",
                        crate::tui::tui_layout::truncate_display_width(
                            &clean_text(&profile.name),
                            usize::from(area.width.saturating_sub(18))
                        )
                    ),
                    Style::default()
                        .fg(tui_theme::ERROR)
                        .add_modifier(Modifier::BOLD),
                ),
            ]),
            Line::styled(
                if compact {
                    "API key removed too."
                } else {
                    "Its API key will be removed from the system keyring."
                },
                tui_theme::muted(),
            ),
            Line::styled(
                if compact {
                    "Cannot be undone."
                } else {
                    "This action cannot be undone."
                },
                tui_theme::muted(),
            ),
            Line::from(""),
            Line::from(vec![
                Span::styled(
                    delete_label,
                    Style::default()
                        .bg(tui_theme::SELECTED_BG)
                        .fg(tui_theme::ERROR)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::raw("  "),
                Span::styled(
                    cancel_label,
                    Style::default()
                        .bg(tui_theme::SELECTED_BG)
                        .fg(tui_theme::TEXT)
                        .add_modifier(Modifier::BOLD),
                ),
            ]),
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
        let inner = block.inner(popup);
        let buttons_y = inner
            .y
            .saturating_add(4)
            .min(inner.bottom().saturating_sub(1));
        let delete_width = u16::try_from(Span::raw(delete_label).width()).unwrap_or(u16::MAX);
        let cancel_width = u16::try_from(Span::raw(cancel_label).width()).unwrap_or(u16::MAX);
        let cancel_x = inner.x.saturating_add(delete_width).saturating_add(2);
        if inner.height >= 5 && inner.width > 0 {
            self.add_hit(
                Rect {
                    x: inner.x,
                    y: buttons_y,
                    width: delete_width.min(inner.width),
                    height: 1,
                },
                SettingsHit::DeleteConfirm,
            );
            let remaining = inner.right().saturating_sub(cancel_x);
            if remaining > 0 {
                self.add_hit(
                    Rect {
                        x: cancel_x,
                        y: buttons_y,
                        width: cancel_width.min(remaining),
                        height: 1,
                    },
                    SettingsHit::DeleteCancel,
                );
            }
        }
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

    pub async fn key(
        &mut self,
        key: KeyEvent,
        store: &Store,
        config_store: &ConfigStore,
    ) -> Result<bool> {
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
        let current = profiles.get(self.selected).cloned();
        self.message.clear();
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if key.code == KeyCode::Char('r') && ctrl {
            let target = match &self.screen {
                Screen::Models(_) => current.as_ref(),
                _ => current.as_ref(),
            };
            if let Some(profile) = target {
                let fetch =
                    models::refresh_connection(store, &profile.id, Some(config_store)).await?;
                self.message =
                    format!("Refreshed {} models from {}", fetch.models.len(), fetch.url);
                if matches!(self.screen, Screen::Models(_)) {
                    self.screen = Screen::Models(0);
                }
            }
            return Ok(false);
        }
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
                                self.screen = Screen::Form(Box::new(Form::new(Some(profile))));
                            }
                            KeyCode::Char('m' | 'M') => self.screen = Screen::Models(0),
                            KeyCode::Char('d' | 'D') => self.screen = Screen::Delete,
                            KeyCode::Char('t' | 'T') => {
                                let lease = store.acquire(&profile.id)?;
                                let fetch =
                                    accordcode_gateway::check_connection_detailed(&lease).await?;
                                let headers = accordcode_gateway::headers::last_effective_headers()
                                    .into_iter()
                                    .map(|(name, value)| format!("{name}: {value}"))
                                    .collect::<Vec<_>>()
                                    .join(" · ");
                                self.message = format!(
                                    "OK · {} models · {} · headers: {headers}",
                                    fetch.models.len(),
                                    fetch.url
                                );
                            }
                            _ => {}
                        }
                    }
                }
            },
            Screen::Form(form) => {
                if (matches!(key.code, KeyCode::Char('s' | 'S')) && ctrl)
                    || (key.code == KeyCode::Enter && form.is_key_field())
                {
                    let (message, id) = form.save(store, config_store).await?;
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
                    let entries = model_entries(&profile);
                    match key.code {
                        KeyCode::Up => *selected = selected.saturating_sub(1),
                        KeyCode::Down => {
                            *selected = (*selected + 1).min(entries.len().saturating_sub(1))
                        }
                        KeyCode::Enter if !entries.is_empty() => {
                            let id = profile.id.clone();
                            let chosen = entries[*selected].id.clone();
                            let mut profile = profile.clone();
                            profile.model_ids.retain(|model| model != &chosen);
                            profile.model_ids.insert(0, chosen);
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
                if matches!(key.code, KeyCode::Char('n' | 'N')) {
                    self.screen = Screen::List;
                    return Ok(false);
                }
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
        Span::styled(
            crate::tui::tui_layout::truncate_display_width(
                &clean_text(&profile.name),
                width.saturating_sub(if active { 12 } else { 4 }),
            ),
            primary,
        ),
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
        Line::from(vec![
            Span::raw("    "),
            Span::styled(
                crate::tui::tui_layout::tail(&detail, width.saturating_sub(4)),
                secondary,
            ),
        ]),
        Line::from(vec![
            Span::raw("    "),
            Span::styled(
                crate::tui::tui_layout::tail(profile.id.as_str(), width.saturating_sub(4)),
                tertiary,
            ),
        ]),
    ];
    lines
        .into_iter()
        .map(|line| tui_theme::pad_line(line.style(base), width, base))
        .collect()
}

#[cfg(test)]
mod advanced_tests {
    #[test]
    fn narrow_connection_hints_keep_complete_actions() {
        let settings = super::Settings::new();
        for width in 20..=120 {
            let hints = settings.hints(width);
            assert!(hints.width() <= width as usize, "{width}: {hints}");
            assert!(hints.to_string().contains("esc chat"));
            assert!(hints.to_string().contains("a add"));
        }
    }
    use super::*;

    #[test]
    fn advanced_fields_toggle_by_mouse_and_keyboard_without_losing_values() {
        use std::os::unix::fs::DirBuilderExt;
        let path = std::env::temp_dir().join(format!(
            "accordcode-advanced-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&path)
            .unwrap();
        let store = Store::open(&path, accordcode_connections::SecretToolStore::default()).unwrap();
        let mut settings = Settings::new();
        settings.add_hit(Rect::new(0, 0, 20, 1), SettingsHit::DeleteConfirm);
        assert!(!settings.click(0, 0, &store).unwrap());
        settings.screen = Screen::Delete;
        settings.add_hit(Rect::new(0, 0, 20, 1), SettingsHit::AddConnection);
        assert!(!settings.click(0, 0, &store).unwrap());
        settings.hits.borrow_mut().clear();
        settings.add_hit(Rect::new(0, 0, 20, 1), SettingsHit::DeleteCancel);
        assert!(settings.click(0, 0, &store).unwrap());
        assert!(matches!(settings.screen, Screen::List));
        settings.screen = Screen::Form(Box::new(Form::new(None)));
        settings.add_hit(Rect::new(0, 0, 20, 1), SettingsHit::FormField(6));
        settings.click(0, 0, &store).unwrap();
        let Screen::Form(form) = &mut settings.screen else {
            panic!("expected form")
        };
        assert!(form.advanced_open);
        assert!(form.field_at(7) == Some(FormField::Profile));
        assert!(form.field_at(8) == Some(FormField::Headers));
        form.headers = "X-Test: value".to_owned();
        form.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(!form.advanced_open);
        assert!(form.field_at(7).is_none());
        form.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert_eq!(form.headers, "X-Test: value");
        settings.click(0, 0, &store).unwrap();
        let Screen::Form(form) = &settings.screen else {
            panic!("expected form")
        };
        assert!(!form.advanced_open);
        std::fs::remove_dir_all(path).unwrap();
    }
}
