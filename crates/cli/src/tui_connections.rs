use accordcode_domain::{
    AccordError, ApiProtocol, ClientProfile, ConnectionProfile, ConnectionStore, Result,
    SecretValue,
};
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::{
    Frame,
    layout::Rect,
    style::{Color, Style},
    text::Line,
    widgets::{Block, Borders, Paragraph, Wrap},
};
use zeroize::Zeroizing;

use crate::{connections::Store, terminal::clean_text};

const PROTOCOLS: [(ApiProtocol, &str); 3] = [
    (ApiProtocol::OpenAiChatCompletions, "OpenAI Chat"),
    (ApiProtocol::AnthropicMessages, "Anthropic Messages"),
    (ApiProtocol::OpenAiResponses, "OpenAI Responses"),
];
const PROFILES: [(ClientProfile, &str); 4] = [
    (ClientProfile::Default, "Default"),
    (ClientProfile::ClaudeCode, "Claude Code"),
    (ClientProfile::Codex, "Codex"),
    (ClientProfile::OpenCode, "OpenCode"),
];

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

    fn save(&self, store: &Store) -> Result<String> {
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
        Ok(if outcome.cleanup_pending {
            "Saved. Secret cleanup is pending.".to_owned()
        } else {
            "Connection saved".to_owned()
        })
    }

    fn lines(&self) -> Vec<Line<'static>> {
        let key = if self.key.is_empty() && self.previous.is_some() {
            "unchanged".to_owned()
        } else {
            "•".repeat(self.key.len().min(64))
        };
        let fields = [
            ("Name", clean_text(&self.name)),
            ("API base URL", clean_text(&self.url)),
            ("Protocol", PROTOCOLS[self.protocol].1.to_owned()),
            ("Model IDs (comma-separated)", clean_text(&self.models)),
            ("Client profile", PROFILES[self.profile].1.to_owned()),
            ("API key", key),
        ];
        fields
            .into_iter()
            .enumerate()
            .map(|(index, (label, value))| choice(index == self.field, format!("{label}  {value}")))
            .collect()
    }
}

fn choice(selected: bool, value: String) -> Line<'static> {
    let line = Line::from(format!("{} {value}", if selected { "›" } else { " " }));
    if selected {
        line.style(Style::default().fg(Color::Cyan))
    } else {
        line
    }
}

impl Settings {
    pub fn new() -> Self {
        Self {
            selected: 0,
            message: String::new(),
            screen: Screen::List,
        }
    }

    pub fn render(&self, frame: &mut Frame<'_>, area: Rect, store: &Store) {
        let profiles = store.list().unwrap_or_default();
        let active = store.selected_connection().ok().flatten();
        let current = profiles.get(self.selected);
        let (mut lines, footer) = match &self.screen {
            Screen::List => {
                let visible = usize::from(area.height.saturating_sub(6)).max(1);
                let start = self.selected.saturating_sub(visible - 1);
                let mut lines: Vec<_> = profiles
                    .iter()
                    .enumerate()
                    .skip(start)
                    .take(visible)
                    .map(|(index, profile)| {
                        let marker = if active.as_ref() == Some(&profile.id) {
                            "●"
                        } else {
                            "○"
                        };
                        choice(
                            index == self.selected,
                            format!(
                                "{marker} {}  ·  {}  ·  {}",
                                clean_text(&profile.name),
                                clean_text(&profile.model_ids[0]),
                                profile.id.as_str()
                            ),
                        )
                    })
                    .collect();
                if profiles.is_empty() {
                    lines.push(Line::from("Add a connection to start chatting."));
                }
                (
                    lines,
                    "A Add   E Edit / rotate key   Enter Activate   M Model   D Delete   Esc Back",
                )
            }
            Screen::Form(form) => (
                form.lines(),
                "Tab Next field   ←/→ Change option   Ctrl+S Save   Esc Cancel",
            ),
            Screen::Models(selected) => (
                current
                    .into_iter()
                    .flat_map(|profile| profile.model_ids.iter())
                    .enumerate()
                    .map(|(index, model)| choice(index == *selected, clean_text(model)))
                    .collect(),
                "↑/↓ Choose model   Enter Save   Esc Cancel",
            ),
            Screen::Delete => (
                vec![Line::from(format!(
                    "Delete {} and remove its key?",
                    current.map_or("", |profile| &profile.name)
                ))],
                "Y Delete   Esc Cancel",
            ),
        };
        lines.push(Line::from(""));
        if !self.message.is_empty() {
            lines.push(Line::from(clean_text(&self.message)));
        }
        lines.push(Line::from(footer).style(Style::default().fg(Color::DarkGray)));
        frame.render_widget(
            Paragraph::new(lines)
                .block(
                    Block::default()
                        .borders(Borders::ALL)
                        .title(" Connections "),
                )
                .wrap(Wrap { trim: false }),
            area,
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
                    self.message = form.save(store)?;
                    self.screen = Screen::List;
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
                    self.selected = 0;
                    self.screen = Screen::List;
                    result?;
                    self.message = "Connection deleted".to_owned();
                }
            }
        }
        Ok(false)
    }
}
