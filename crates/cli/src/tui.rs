use std::{
    io,
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};

use accordcode_claude_bridge::CouncilUi;
use accordcode_connections::SecretToolStore;
use accordcode_domain::{
    AccordError, Cancellation, ConnectionProfile, ConnectionStore, ContentBlock, Message,
    MessageRole, Result,
};
use accordcode_gateway::HttpModelTransport;
use ratatui::{
    DefaultTerminal, Frame,
    crossterm::{
        event::{
            self, DisableBracketedPaste, EnableBracketedPaste, Event, KeyCode, KeyEvent,
            KeyEventKind, KeyModifiers,
        },
        execute,
    },
    layout::{Constraint, Layout},
    style::{Color, Modifier, Style},
    text::{Line, Span, Text},
    widgets::{Block, Borders, Paragraph, Wrap},
};
use tokio::sync::mpsc;
use zeroize::Zeroizing;

use crate::{
    connections::Store,
    terminal::{clean_text, exchange},
    terminal_council,
    tui_connections::Settings,
};

const ACCENT: Color = Color::Cyan;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Chat,
    Connections,
    Council,
}

enum Reply {
    Delta(String),
    Done(Result<Vec<Message>>),
}

struct Pending {
    request: String,
    text: String,
    cancel: Cancellation,
    replies: mpsc::UnboundedReceiver<Reply>,
}

impl Drop for Pending {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

struct App {
    page: Page,
    settings: Settings,
    store: Arc<Store>,
    transport: Arc<HttpModelTransport<SecretToolStore>>,
    council: CouncilUi<SecretToolStore>,
    council_output: String,
    council_input: String,
    council_poll: Instant,
    input: String,
    history: Vec<Message>,
    profile: Option<ConnectionProfile>,
    pending: Option<Pending>,
    scroll: u16,
    notice: String,
}

pub async fn run(storage: &Path) -> Result<()> {
    let store = Arc::new(Store::open(storage, SecretToolStore::default())?);
    let active = store
        .selected_connection()?
        .map(|id| store.get(&id))
        .transpose()?
        .flatten();
    let mut app = App {
        page: if active.is_some() {
            Page::Chat
        } else {
            Page::Connections
        },
        settings: Settings::new(),
        transport: Arc::new(HttpModelTransport::new(Arc::clone(&store))?),
        council: CouncilUi::new(Arc::clone(&store), storage)?,
        store,
        council_output: String::new(),
        council_input: String::new(),
        council_poll: Instant::now(),
        profile: active,
        history: Vec::new(),
        pending: None,
        input: String::new(),
        scroll: 0,
        notice: String::new(),
    };
    let mut terminal = ratatui::try_init().map_err(terminal_error)?;
    let result = match execute!(io::stdout(), EnableBracketedPaste) {
        Ok(()) => event_loop(&mut terminal, &mut app).await,
        Err(error) => Err(terminal_error(error)),
    };
    let disabled = execute!(io::stdout(), DisableBracketedPaste).map_err(terminal_error);
    let restored = ratatui::try_restore().map_err(terminal_error);
    result.and(disabled).and(restored)
}

async fn event_loop(terminal: &mut DefaultTerminal, app: &mut App) -> Result<()> {
    let mut dirty = true;
    loop {
        if app.collect() || app.tick() || dirty {
            terminal
                .draw(|frame| app.render(frame))
                .map_err(terminal_error)?;
            dirty = false;
        }
        if event::poll(Duration::ZERO).map_err(terminal_error)? {
            match event::read().map_err(terminal_error)? {
                Event::Key(key) if key.kind != KeyEventKind::Release => {
                    if app.key(key) {
                        return Ok(());
                    }
                    dirty = true;
                }
                Event::Paste(text) => {
                    app.paste(&Zeroizing::new(text));
                    dirty = true;
                }
                Event::Resize(_, _) => dirty = true,
                _ => {}
            }
            tokio::task::yield_now().await;
        } else {
            tokio::time::sleep(Duration::from_millis(32)).await;
        }
    }
}

impl App {
    fn paste(&mut self, text: &str) {
        match self.page {
            Page::Connections => self.settings.paste(text),
            Page::Chat => {
                for ch in text.chars().filter(|ch| !ch.is_control() || *ch == '\n') {
                    if self.input.len() + ch.len_utf8() > 32 * 1024 {
                        break;
                    }
                    self.input.push(ch);
                }
            }
            Page::Council => {
                for ch in text.chars().filter(|ch| !ch.is_control()) {
                    if self.council_input.len() + ch.len_utf8() > 32 * 1024 {
                        break;
                    }
                    self.council_input.push(ch);
                }
            }
        }
    }

    fn key(&mut self, key: KeyEvent) -> bool {
        let control = key.modifiers.contains(KeyModifiers::CONTROL);
        if control && key.code == KeyCode::Char('q') {
            return true;
        }
        if control && key.code == KeyCode::Char('c') {
            if let Some(pending) = &self.pending {
                pending.cancel.cancel();
                self.notice = "Stopping response…".into();
                return false;
            }
            return true;
        }
        let result = match key.code {
            KeyCode::F(1) => self.open(Page::Chat),
            KeyCode::F(2) => self.open(Page::Connections),
            KeyCode::F(3) => self.open(Page::Council),
            _ => match self.page {
                Page::Connections => match self.settings.key(key, &self.store) {
                    Ok(true) => self.open(Page::Chat),
                    Ok(false) => Ok(()),
                    Err(error) => Err(error),
                },
                Page::Chat => self.chat_key(key),
                Page::Council => self.council_key(key),
            },
        };
        if let Err(error) = result {
            self.notice = clean_text(&error.message);
        }
        false
    }

    fn open(&mut self, page: Page) -> Result<()> {
        self.notice.clear();
        self.scroll = 0;
        self.page = page;
        if page == Page::Chat && self.pending.is_none() {
            self.sync_profile()?;
        }
        if page == Page::Council {
            self.council_output =
                terminal_council::output(&mut self.council, &self.store, "status")?;
            self.council_poll = Instant::now();
        }
        Ok(())
    }

    fn sync_profile(&mut self) -> Result<()> {
        let selected = match self.store.selected_connection()? {
            Some(id) => self.store.get(&id)?,
            None => None,
        };
        if selected != self.profile {
            self.profile = selected;
            self.history.clear();
        }
        Ok(())
    }

    fn chat_key(&mut self, key: KeyEvent) -> Result<()> {
        if key.code == KeyCode::Char('l')
            && key.modifiers.contains(KeyModifiers::CONTROL)
            && self.pending.is_none()
        {
            self.history.clear();
            self.scroll = 0;
            self.notice = "Chat history cleared.".into();
            return Ok(());
        }
        match key.code {
            KeyCode::Enter => self.send(),
            KeyCode::Esc => {
                if let Some(pending) = &self.pending {
                    pending.cancel.cancel();
                }
                Ok(())
            }
            KeyCode::PageUp => {
                self.scroll = self.scroll.saturating_add(12);
                Ok(())
            }
            KeyCode::PageDown => {
                self.scroll = self.scroll.saturating_sub(12);
                Ok(())
            }
            _ => {
                edit_input(&mut self.input, key);
                Ok(())
            }
        }
    }

    fn council_key(&mut self, key: KeyEvent) -> Result<()> {
        match key.code {
            KeyCode::Enter => {
                let command = std::mem::take(&mut self.council_input);
                let command = command.trim();
                self.council_output = terminal_council::output(
                    &mut self.council,
                    &self.store,
                    if command.is_empty() {
                        "status"
                    } else {
                        command
                    },
                )?;
                self.scroll = 0;
                self.notice.clear();
                self.council_poll = Instant::now();
            }
            KeyCode::Esc => return self.open(Page::Chat),
            KeyCode::PageUp => self.scroll = self.scroll.saturating_sub(12),
            KeyCode::PageDown => self.scroll = self.scroll.saturating_add(12),
            _ => edit_input(&mut self.council_input, key),
        }
        Ok(())
    }

    fn send(&mut self) -> Result<()> {
        if self.pending.is_some() || self.input.trim().is_empty() {
            return Ok(());
        }
        self.sync_profile()?;
        let Some(profile) = self.profile.clone() else {
            self.open(Page::Connections)?;
            return Err(AccordError::invalid(
                "Select a connection before sending a message",
            ));
        };
        let request = std::mem::take(&mut self.input);
        let outgoing = request.clone();
        let history = self.history.clone();
        let transport = Arc::clone(&self.transport);
        let (sender, replies) = mpsc::unbounded_channel();
        let cancel = Cancellation::default();
        let worker_cancel = cancel.clone();
        tokio::spawn(async move {
            let result = exchange(
                &transport,
                &profile,
                history,
                outgoing.trim(),
                worker_cancel,
                &mut |text| {
                    sender
                        .send(Reply::Delta(clean_text(text)))
                        .map_err(|_| AccordError::invalid("Chat screen closed"))
                },
            )
            .await;
            let _ = sender.send(Reply::Done(result));
        });
        self.pending = Some(Pending {
            request,
            text: String::new(),
            cancel,
            replies,
        });
        self.notice.clear();
        self.scroll = 0;
        Ok(())
    }

    fn tick(&mut self) -> bool {
        if self.page != Page::Council || self.council_poll.elapsed() < Duration::from_millis(200) {
            return false;
        }
        self.council_poll = Instant::now();
        match terminal_council::output(&mut self.council, &self.store, "status") {
            Ok(output) => {
                let changed = output != self.council_output;
                self.council_output = output;
                changed
            }
            Err(error) => {
                let notice = clean_text(&error.message);
                let changed = notice != self.notice;
                self.notice = notice;
                changed
            }
        }
    }

    fn collect(&mut self) -> bool {
        let Some(pending) = &mut self.pending else {
            return false;
        };
        let mut changed = false;
        while let Ok(reply) = pending.replies.try_recv() {
            changed = true;
            match reply {
                Reply::Delta(text) => pending.text.push_str(&text),
                Reply::Done(result) => {
                    match result {
                        Ok(history) => self.history = history,
                        Err(error) => {
                            if self.input.is_empty() {
                                self.input = std::mem::take(&mut pending.request);
                            }
                            self.notice = clean_text(&error.message);
                        }
                    }
                    self.pending = None;
                    break;
                }
            }
        }
        changed
    }

    fn render(&self, frame: &mut Frame) {
        let [header, body, footer] = Layout::vertical([
            Constraint::Length(3),
            Constraint::Min(1),
            Constraint::Length(1),
        ])
        .areas(frame.area());
        let title = [
            ("F1 Chat", Page::Chat),
            ("F2 Connections", Page::Connections),
            ("F3 Council", Page::Council),
        ];
        let mut tabs = vec![Span::styled(
            " AccordCode   ",
            Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
        )];
        for (label, page) in title {
            let style = if self.page == page {
                Style::default().fg(ACCENT).add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(Color::Gray)
            };
            tabs.extend([Span::styled(label, style), Span::raw("   ")]);
        }
        frame.render_widget(
            Paragraph::new(Line::from(tabs)).block(Block::default().borders(Borders::BOTTOM)),
            header,
        );

        if self.page == Page::Connections {
            self.settings.render(frame, body, &self.store);
        } else {
            let [content, composer] =
                Layout::vertical([Constraint::Min(1), Constraint::Length(4)]).areas(body);
            let (text, label, input, hint) = if self.page == Page::Chat {
                (
                    self.chat_text(),
                    self.chat_title(),
                    self.input.as_str(),
                    "Enter Send · Esc Stop · PgUp/PgDn Scroll · Ctrl+L Clear",
                )
            } else {
                (
                    Text::from(self.council_output.as_str()),
                    "Council".to_owned(),
                    self.council_input.as_str(),
                    "Enter Run · empty Enter Refresh · help Commands",
                )
            };
            let panel = Paragraph::new(text)
                .wrap(Wrap { trim: false })
                .block(Block::bordered().title(label));
            let bottom = panel
                .line_count(content.width)
                .saturating_sub(usize::from(content.height));
            let follow = if self.page == Page::Chat {
                u16::try_from(bottom)
                    .unwrap_or(u16::MAX)
                    .saturating_sub(self.scroll)
            } else {
                self.scroll.min(u16::try_from(bottom).unwrap_or(u16::MAX))
            };
            frame.render_widget(panel.scroll((follow, 0)), content);
            let editor = Paragraph::new(input)
                .wrap(Wrap { trim: false })
                .block(Block::bordered().title(hint));
            let lines = editor.line_count(composer.width).saturating_sub(2).max(1);
            let visible = usize::from(composer.height.saturating_sub(2));
            let scroll = u16::try_from(lines.saturating_sub(visible)).unwrap_or(u16::MAX);
            frame.render_widget(editor.scroll((scroll, 0)), composer);
            let width = usize::from(composer.width.saturating_sub(2));
            if width > 1 && visible > 0 {
                let last = input.rsplit('\n').next().unwrap_or("");
                let column = Line::from(last).width() % width;
                frame.set_cursor_position((
                    composer.x + 1 + u16::try_from(column).unwrap_or_default(),
                    composer.y
                        + 1
                        + u16::try_from(lines.saturating_sub(1).min(visible - 1))
                            .unwrap_or_default(),
                ));
            }
        }
        let footer_text = if self.notice.is_empty() {
            " Ctrl+Q Exit"
        } else {
            &self.notice
        };
        frame.render_widget(
            Paragraph::new(footer_text).style(Style::default().fg(Color::Gray)),
            footer,
        );
    }

    fn chat_title(&self) -> String {
        match &self.profile {
            Some(profile) => format!(" {} · {} ", profile.name, clean_text(&profile.model_ids[0])),
            None => " Chat · choose a connection in F2 ".to_owned(),
        }
    }

    fn chat_text(&self) -> Text<'static> {
        let mut lines = Vec::new();
        if self.history.is_empty() && self.pending.is_none() {
            lines.push(Line::from(" Type a message to start."));
        }
        for message in &self.history {
            let label = if message.role == MessageRole::User {
                "You"
            } else {
                "Model"
            };
            for block in &message.content {
                if let ContentBlock::Text { text } = block {
                    add_message(&mut lines, label, text);
                }
            }
        }
        if let Some(pending) = &self.pending {
            add_message(&mut lines, "You", &pending.request);
            let text = if pending.text.is_empty() {
                "Waiting for response…"
            } else {
                &pending.text
            };
            add_message(&mut lines, "Model", text);
        }
        Text::from(lines)
    }
}

fn add_message(lines: &mut Vec<Line<'static>>, label: &'static str, text: &str) {
    lines.push(Line::styled(
        label,
        Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
    ));
    lines.extend(
        clean_text(text)
            .split('\n')
            .map(|line| Line::from(line.to_owned())),
    );
    lines.push(Line::default());
}

fn edit_input(input: &mut String, key: KeyEvent) {
    match key.code {
        KeyCode::Backspace => {
            input.pop();
        }
        KeyCode::Char(ch)
            if input.len() < 32 * 1024
                && !key
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
        {
            input.push(ch);
        }
        _ => {}
    }
}

fn terminal_error(_: io::Error) -> AccordError {
    AccordError::invalid("Cannot operate the terminal")
}
