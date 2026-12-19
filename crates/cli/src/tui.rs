use std::{
    io,
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};

use accordcode_claude_bridge::CouncilUi;
use accordcode_connections::SecretToolStore;
use accordcode_domain::{
    AccordError, Cancellation, ConnectionProfile, ConnectionStore, ContentBlock, ErrorKind,
    Message, MessageRole, Result,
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
    layout::{Constraint, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span, Text},
    widgets::{Clear, Paragraph, Wrap},
};
use tokio::sync::mpsc;
use zeroize::Zeroizing;

use crate::{
    connections::Store,
    terminal::{clean_text, exchange},
    terminal_council,
    tui_connections::{Settings, profile_name, protocol_name},
    tui_input::{Editor, INPUT_LIMIT},
    tui_theme::{self, ACCENT, ACTIVE, ERROR, MUTED, Tone, WARNING},
};

const CHAT_COMMANDS: [(&str, &str); 6] = [
    ("/help", "Show keyboard shortcuts and commands"),
    ("/chat", "Return to chat"),
    ("/connections", "Manage saved API connections"),
    ("/council", "Open Council"),
    ("/clear", "Clear chat history"),
    ("/quit", "Close AccordCode"),
];

const MAX_INPUT_HISTORY: usize = 50;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AccessMode {
    Trust,
    Auto,
    Write,
    Plan,
    Council,
}

impl AccessMode {
    fn next(self) -> Self {
        match self {
            Self::Trust => Self::Auto,
            Self::Auto => Self::Write,
            Self::Write => Self::Plan,
            Self::Plan => Self::Council,
            Self::Council => Self::Trust,
        }
    }

    fn line(self) -> Line<'static> {
        let text = match self {
            Self::Trust => "trust this directory",
            Self::Auto => "auto mode on",
            Self::Write => "write mode on",
            Self::Plan => "plan mode on",
            Self::Council => "council mode",
        };
        let indicator = if self == Self::Council {
            "◆ "
        } else {
            "⏵⏵ "
        };
        Line::from(vec![
            Span::styled(indicator, tui_theme::accent_bold()),
            Span::styled(
                text.to_owned(),
                Style::default()
                    .fg(tui_theme::TEXT)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(" (shift+tab to cycle)", tui_theme::muted()),
        ])
    }

    fn system_prompt(self, cwd: &str) -> Option<String> {
        match self {
            Self::Trust => Some(format!(
                "The working directory {cwd} is trusted for this session."
            )),
            Self::Auto | Self::Council => None,
            Self::Write => Some(
                "Write mode: provide concrete code, complete file contents, or patches in fenced code blocks instead of only high-level advice."
                    .to_owned(),
            ),
            Self::Plan => Some(
                "Plan mode: respond with a concise, ordered implementation plan and key trade-offs. Do not write full implementation code unless explicitly asked."
                    .to_owned(),
            ),
        }
    }
}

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
    started: Instant,
}

impl Drop for Pending {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

struct Notice {
    text: String,
    tone: Tone,
}

struct App {
    page: Page,
    settings: Settings,
    store: Arc<Store>,
    transport: Arc<HttpModelTransport<SecretToolStore>>,
    council: CouncilUi<SecretToolStore>,
    council_output: String,
    council_input: Editor,
    council_poll: Instant,
    council_live: bool,
    input: Editor,
    input_history: Vec<String>,
    history_index: Option<usize>,
    history_draft: String,
    command_index: usize,
    help_open: bool,
    quit_requested: bool,
    history: Vec<Message>,
    profile: Option<ConnectionProfile>,
    pending: Option<Pending>,
    scroll: u16,
    notice: Option<Notice>,
    anim_poll: Instant,
    cwd: String,
    mode: AccessMode,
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
        council_input: Editor::new(),
        council_poll: Instant::now(),
        council_live: false,
        input: Editor::new(),
        input_history: Vec::new(),
        history_index: None,
        history_draft: String::new(),
        command_index: 0,
        help_open: false,
        quit_requested: false,
        profile: active,
        history: Vec::new(),
        pending: None,
        scroll: 0,
        notice: None,
        anim_poll: Instant::now(),
        cwd: std::env::current_dir()
            .map(|path| path.display().to_string())
            .unwrap_or_else(|_| ".".to_owned()),
        mode: AccessMode::Auto,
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
    fn set_notice(&mut self, text: impl Into<String>, tone: Tone) {
        self.notice = Some(Notice {
            text: text.into(),
            tone,
        });
    }

    fn clear_notice(&mut self) {
        self.notice = None;
    }

    fn reset_history_nav(&mut self) {
        self.history_index = None;
        self.history_draft.clear();
    }

    fn paste(&mut self, text: &str) {
        match self.page {
            Page::Connections => self.settings.paste(text),
            Page::Chat => {
                let mut normalized = String::with_capacity(text.len());
                let mut chars = text.chars().peekable();
                while let Some(ch) = chars.next() {
                    if ch == '\r' {
                        if chars.peek() == Some(&'\n') {
                            chars.next();
                        }
                        normalized.push('\n');
                    } else {
                        normalized.push(ch);
                    }
                }
                if self.input.insert_str(&normalized, INPUT_LIMIT) {
                    self.command_index = 0;
                    self.reset_history_nav();
                }
            }
            Page::Council => {
                let cleaned: String = text.chars().filter(|ch| !ch.is_control()).collect();
                self.council_input.insert_str(&cleaned, INPUT_LIMIT);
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
                self.set_notice("Stopping response…", Tone::Info);
                return false;
            }
            return true;
        }
        if self.help_open {
            if matches!(key.code, KeyCode::Esc | KeyCode::Enter | KeyCode::Char('?')) {
                self.help_open = false;
            }
            return false;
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
            self.set_notice(clean_text(&error.message), Tone::Error);
        }
        self.quit_requested
    }

    fn open(&mut self, page: Page) -> Result<()> {
        self.clear_notice();
        self.settings.clear_message();
        self.scroll = 0;
        self.help_open = false;
        self.command_index = 0;
        self.page = page;
        if page == Page::Chat {
            if self.mode == AccessMode::Council {
                self.mode = AccessMode::Auto;
            }
            if self.pending.is_none() {
                self.sync_profile()?;
            }
        }
        if page == Page::Council {
            self.mode = AccessMode::Council;
            self.council_output =
                terminal_council::output(&mut self.council, &self.store, "status")?;
            self.council_poll = Instant::now();
            self.council_live = true;
        }
        Ok(())
    }

    fn cycle_mode(&mut self) -> Result<()> {
        let next = self.mode.next();
        self.mode = next;
        if next == AccessMode::Council {
            self.open(Page::Council)?;
        } else if self.page == Page::Council {
            self.page = Page::Chat;
            self.scroll = 0;
            self.command_index = 0;
            if self.pending.is_none() {
                self.sync_profile()?;
            }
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

    fn chat_palette(&self) -> Vec<(&'static str, &'static str)> {
        chat_palette_matches(self.input.text())
    }

    fn selected_palette_command(&self) -> Option<&'static str> {
        let matches = self.chat_palette();
        if matches.is_empty() {
            return None;
        }
        let index = self.command_index.min(matches.len() - 1);
        Some(matches[index].0)
    }

    fn exact_chat_command(text: &str) -> Option<&'static str> {
        let trimmed = text.trim();
        CHAT_COMMANDS
            .iter()
            .find(|(command, _)| *command == trimmed)
            .map(|(command, _)| *command)
    }

    fn palette_step(&mut self, delta: isize) -> bool {
        let len = self.chat_palette().len();
        if len == 0 {
            return false;
        }
        self.command_index =
            ((self.command_index as isize + delta).rem_euclid(len as isize)) as usize;
        true
    }

    fn execute_chat_command(&mut self, command: &str) -> Result<()> {
        match command {
            "/help" => {
                self.input.clear();
                self.command_index = 0;
                self.reset_history_nav();
                self.clear_notice();
                self.help_open = true;
            }
            "/chat" => {
                self.input.clear();
                self.reset_history_nav();
                self.open(Page::Chat)?;
            }
            "/connections" => {
                self.input.clear();
                self.reset_history_nav();
                self.open(Page::Connections)?;
            }
            "/council" => {
                self.input.clear();
                self.reset_history_nav();
                self.open(Page::Council)?;
            }
            "/clear" => {
                if self.pending.is_some() {
                    self.set_notice(
                        "Stop the current response before clearing history.",
                        Tone::Warning,
                    );
                } else {
                    self.input.clear();
                    self.command_index = 0;
                    self.reset_history_nav();
                    self.history.clear();
                    self.scroll = 0;
                    self.set_notice("Chat history cleared.", Tone::Success);
                }
            }
            "/quit" => {
                self.quit_requested = true;
            }
            _ => {}
        }
        Ok(())
    }

    fn history_previous(&mut self) {
        if self.input_history.is_empty() {
            return;
        }
        let next = match self.history_index {
            None => {
                self.history_draft = self.input.text().to_owned();
                self.input_history.len() - 1
            }
            Some(0) => 0,
            Some(index) => index - 1,
        };
        self.history_index = Some(next);
        self.input.set(self.input_history[next].clone());
        self.command_index = 0;
    }

    fn history_next(&mut self) {
        let Some(index) = self.history_index else {
            return;
        };
        if index + 1 < self.input_history.len() {
            self.history_index = Some(index + 1);
            self.input.set(self.input_history[index + 1].clone());
        } else {
            self.history_index = None;
            self.input.set(std::mem::take(&mut self.history_draft));
        }
        self.command_index = 0;
    }

    fn chat_key(&mut self, key: KeyEvent) -> Result<()> {
        if key.code == KeyCode::Char('l')
            && key.modifiers.contains(KeyModifiers::CONTROL)
            && self.pending.is_none()
        {
            self.history.clear();
            self.scroll = 0;
            self.set_notice("Chat history cleared.", Tone::Success);
            return Ok(());
        }
        match key.code {
            KeyCode::BackTab => self.cycle_mode()?,
            KeyCode::Tab if key.modifiers.contains(KeyModifiers::SHIFT) => self.cycle_mode()?,
            KeyCode::Enter
                if key.modifiers.intersects(
                    KeyModifiers::SHIFT | KeyModifiers::ALT | KeyModifiers::CONTROL,
                ) =>
            {
                if self.input.newline(INPUT_LIMIT) {
                    self.command_index = 0;
                    self.reset_history_nav();
                }
            }
            KeyCode::Char('j') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                if self.input.newline(INPUT_LIMIT) {
                    self.command_index = 0;
                    self.reset_history_nav();
                }
            }
            KeyCode::Enter => {
                if let Some(command) = self.selected_palette_command() {
                    self.execute_chat_command(command)?;
                } else if let Some(command) = Self::exact_chat_command(self.input.text()) {
                    self.execute_chat_command(command)?;
                } else {
                    self.send()?;
                }
            }
            KeyCode::Esc => {
                if let Some(pending) = &self.pending {
                    pending.cancel.cancel();
                    self.set_notice("Stopping response…", Tone::Info);
                } else if !self.chat_palette().is_empty() {
                    self.input.clear();
                    self.command_index = 0;
                    self.reset_history_nav();
                }
            }
            KeyCode::Tab if !self.chat_palette().is_empty() => {
                if let Some(command) = self.selected_palette_command() {
                    self.input.set(command.to_owned());
                    self.command_index = 0;
                }
            }
            KeyCode::Up => {
                if !self.palette_step(-1) && !self.input.move_up_line() {
                    self.history_previous();
                }
            }
            KeyCode::Down => {
                if !self.palette_step(1) && !self.input.move_down_line() {
                    self.history_next();
                }
            }
            KeyCode::PageUp => {
                self.scroll = self.scroll.saturating_add(12);
            }
            KeyCode::PageDown => {
                self.scroll = self.scroll.saturating_sub(12);
            }
            _ => {
                if self.input.apply_key(key, INPUT_LIMIT) {
                    self.command_index = 0;
                    self.reset_history_nav();
                }
            }
        }
        Ok(())
    }

    fn council_key(&mut self, key: KeyEvent) -> Result<()> {
        match key.code {
            KeyCode::BackTab => self.cycle_mode()?,
            KeyCode::Tab if key.modifiers.contains(KeyModifiers::SHIFT) => self.cycle_mode()?,
            KeyCode::Enter => {
                let command = self.council_input.text().trim().to_owned();
                match command.as_str() {
                    "/chat" => {
                        self.council_input.clear();
                        return self.open(Page::Chat);
                    }
                    "/connections" => {
                        self.council_input.clear();
                        return self.open(Page::Connections);
                    }
                    "/council" => {
                        self.council_input.clear();
                        self.council_output =
                            terminal_council::output(&mut self.council, &self.store, "status")?;
                        self.council_live = true;
                        self.scroll = 0;
                        self.clear_notice();
                        self.council_poll = Instant::now();
                        return Ok(());
                    }
                    _ => {}
                }
                let operation = command.split_whitespace().next().unwrap_or("");
                self.council_output = terminal_council::output(
                    &mut self.council,
                    &self.store,
                    if command.is_empty() {
                        "status"
                    } else {
                        &command
                    },
                )?;
                self.council_input.clear();
                self.council_live = !matches!(operation, "help" | "transcript");
                self.scroll = 0;
                self.clear_notice();
                self.council_poll = Instant::now();
            }
            KeyCode::Esc => return self.open(Page::Chat),
            KeyCode::PageUp => {
                self.scroll = self.scroll.saturating_add(12);
            }
            KeyCode::PageDown => {
                self.scroll = self.scroll.saturating_sub(12);
            }
            _ => {
                self.council_input.apply_key(key, INPUT_LIMIT);
            }
        }
        Ok(())
    }

    fn send(&mut self) -> Result<()> {
        if self.pending.is_some() || self.input.text().trim().is_empty() {
            return Ok(());
        }
        self.sync_profile()?;
        let Some(profile) = self.profile.clone() else {
            self.open(Page::Connections)?;
            return Err(AccordError::invalid(
                "Select a connection before sending a message",
            ));
        };
        let request = self.input.take();
        self.reset_history_nav();
        self.command_index = 0;
        let outgoing = request.trim().to_owned();
        if self.input_history.last().map(String::as_str) != Some(outgoing.as_str()) {
            self.input_history.push(outgoing.clone());
            if self.input_history.len() > MAX_INPUT_HISTORY {
                self.input_history.remove(0);
            }
        }
        let history = self.history.clone();
        let transport = Arc::clone(&self.transport);
        let system = self.mode.system_prompt(&self.cwd);
        let (sender, replies) = mpsc::unbounded_channel();
        let cancel = Cancellation::default();
        let worker_cancel = cancel.clone();
        tokio::spawn(async move {
            let result = exchange(
                &transport,
                &profile,
                history,
                &outgoing,
                worker_cancel,
                system,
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
            started: Instant::now(),
        });
        self.anim_poll = Instant::now();
        self.clear_notice();
        self.scroll = 0;
        Ok(())
    }

    fn tick(&mut self) -> bool {
        let mut redraw = false;
        if self.pending.is_some() && self.anim_poll.elapsed() >= Duration::from_millis(80) {
            self.anim_poll = Instant::now();
            redraw = true;
        }
        if self.page != Page::Council
            || !self.council_live
            || self.council_poll.elapsed() < Duration::from_millis(200)
        {
            return redraw;
        }
        self.council_poll = Instant::now();
        match terminal_council::output(&mut self.council, &self.store, "status") {
            Ok(output) => {
                let changed = output != self.council_output;
                self.council_output = output;
                redraw |= changed;
            }
            Err(error) => {
                let text = clean_text(&error.message);
                let changed = self
                    .notice
                    .as_ref()
                    .is_none_or(|notice| notice.tone != Tone::Error || notice.text != text);
                self.set_notice(text, Tone::Error);
                redraw |= changed;
            }
        }
        redraw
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
                                let request = std::mem::take(&mut pending.request);
                                self.input.set(request);
                            }
                            self.notice = Some(Notice {
                                text: if error.kind == ErrorKind::Cancelled {
                                    "Response stopped.".to_owned()
                                } else {
                                    clean_text(&error.message)
                                },
                                tone: if error.kind == ErrorKind::Cancelled {
                                    Tone::Info
                                } else {
                                    Tone::Error
                                },
                            });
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
            Constraint::Min(4),
            Constraint::Length(1),
        ])
        .areas(frame.area());
        self.render_header(frame, header);
        match self.page {
            Page::Chat => self.render_chat(frame, body),
            Page::Connections => self.settings.render(frame, body, &self.store),
            Page::Council => self.render_council(frame, body),
        }
        self.render_footer(frame, footer);
        if self.help_open {
            self.render_help(frame, frame.area());
        }
    }

    fn render_header(&self, frame: &mut Frame, area: Rect) {
        let mut brand = vec![
            Span::styled(
                " ◆ ",
                Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                "AccordCode",
                Style::default()
                    .fg(tui_theme::TEXT)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!(" v{}", env!("CARGO_PKG_VERSION")),
                tui_theme::muted(),
            ),
        ];
        let mut tabs = Vec::new();
        let pages = [
            ("/chat", Page::Chat),
            ("/connections", Page::Connections),
            ("/council", Page::Council),
        ];
        for (index, (label, page)) in pages.iter().enumerate() {
            if index > 0 {
                tabs.push(Span::raw("   "));
            }
            if self.page == *page {
                tabs.push(Span::styled(
                    *label,
                    Style::default()
                        .fg(ACCENT)
                        .add_modifier(Modifier::BOLD | Modifier::UNDERLINED),
                ));
            } else {
                tabs.push(Span::styled(*label, tui_theme::muted()));
            }
        }
        let width = usize::from(area.width);
        let brand_width = brand.iter().map(|span| span.width()).sum::<usize>();
        let tabs_width = tabs.iter().map(|span| span.width()).sum::<usize>();
        let first_line = if brand_width + tabs_width + 2 <= width {
            brand.push(Span::raw(" ".repeat(width - brand_width - tabs_width)));
            brand.extend(tabs);
            brand
        } else {
            brand
        };
        let active = self
            .store
            .selected_connection()
            .ok()
            .flatten()
            .and_then(|id| self.store.get(&id).ok().flatten());
        let info = match active {
            Some(profile) => {
                let model = profile
                    .model_ids
                    .first()
                    .map_or_else(|| "no models".to_owned(), |model| clean_text(model));
                Line::from(vec![
                    Span::raw("   "),
                    Span::styled("● ", Style::default().fg(ACTIVE)),
                    Span::styled(clean_text(&profile.name), tui_theme::label()),
                    Span::styled(
                        format!(" · {model} · {}", protocol_name(profile.protocol)),
                        tui_theme::muted(),
                    ),
                ])
            }
            None => Line::from(vec![
                Span::raw("   "),
                Span::styled("○ no active connection", tui_theme::muted()),
            ]),
        };
        let cwd = Line::from(vec![
            Span::raw("   "),
            Span::styled(self.cwd.clone(), tui_theme::muted()),
        ]);
        frame.render_widget(
            Paragraph::new(Line::from(first_line)),
            Rect {
                x: area.x,
                y: area.y,
                width: area.width,
                height: 1,
            },
        );
        if area.height >= 2 {
            frame.render_widget(
                Paragraph::new(info),
                Rect {
                    x: area.x,
                    y: area.y + 1,
                    width: area.width,
                    height: 1,
                },
            );
        }
        if area.height >= 3 {
            frame.render_widget(
                Paragraph::new(cwd),
                Rect {
                    x: area.x,
                    y: area.y + 2,
                    width: area.width,
                    height: 1,
                },
            );
        }
    }

    fn render_footer(&self, frame: &mut Frame, area: Rect) {
        let left = if let Some(notice) = &self.notice {
            tui_theme::status_line(&notice.text, notice.tone)
        } else if self.page == Page::Connections {
            if !self.settings.message().is_empty() {
                tui_theme::status_line(self.settings.message(), self.settings.message_tone())
            } else {
                self.settings.hints()
            }
        } else {
            self.mode.line()
        };
        let left_width = left.width();
        let available = usize::from(area.width);
        let variants = self.footer_summaries();
        let mut spans = left.spans;
        for right in variants {
            let right_width = right.width();
            if left_width + right_width < available {
                let gap = available.saturating_sub(left_width + right_width);
                spans.push(Span::raw(" ".repeat(gap)));
                spans.extend(right.spans);
                break;
            }
        }
        frame.render_widget(Paragraph::new(Line::from(spans)), area);
    }

    fn footer_summaries(&self) -> Vec<Line<'static>> {
        let active = self
            .store
            .selected_connection()
            .ok()
            .flatten()
            .and_then(|id| self.store.get(&id).ok().flatten());
        let mut suffixes = Vec::new();
        if self.scroll > 0 {
            suffixes.push(Span::styled(" · ↑ scrolled", tui_theme::muted()));
        }
        if let Some(pending) = &self.pending {
            let elapsed = pending.started.elapsed();
            suffixes.push(Span::styled(
                format!(
                    "  {} {:.1}s",
                    tui_theme::spinner(elapsed.as_millis() as u64 / 80),
                    elapsed.as_secs_f32()
                ),
                Style::default().fg(ACCENT),
            ));
        }
        let mut lines = Vec::new();
        if let Some(profile) = active {
            let model = profile
                .model_ids
                .first()
                .map_or_else(|| "no models".to_owned(), |model| clean_text(model));
            let head = vec![
                Span::styled(" ● ", Style::default().fg(ACTIVE)),
                Span::styled(
                    clean_text(&profile.name),
                    Style::default()
                        .fg(tui_theme::TEXT)
                        .add_modifier(Modifier::BOLD),
                ),
            ];
            let details = [
                format!(
                    "  {} · {} · {model}",
                    profile_name(profile.client_profile),
                    protocol_name(profile.protocol)
                ),
                format!(
                    "  {} · {}",
                    profile_name(profile.client_profile),
                    protocol_name(profile.protocol)
                ),
            ];
            for detail in details {
                let mut spans = head.clone();
                spans.push(Span::styled(detail, tui_theme::muted()));
                spans.extend(suffixes.iter().cloned());
                spans.push(Span::raw(" "));
                lines.push(Line::from(spans));
            }
            let mut compact = head;
            compact.extend(suffixes.iter().cloned());
            compact.push(Span::raw(" "));
            lines.push(Line::from(compact));
        } else {
            let mut spans = vec![Span::styled(" ○ no connection", tui_theme::muted())];
            spans.extend(suffixes.iter().cloned());
            spans.push(Span::raw(" "));
            lines.push(Line::from(spans));
        }
        lines
    }

    fn render_chat(&self, frame: &mut Frame, area: Rect) {
        let composer_width = area.width.saturating_sub(2).max(1);
        let composer_height = composer_height(&self.input, composer_width, area.height);
        let [conversation, composer] =
            Layout::vertical([Constraint::Min(3), Constraint::Length(composer_height)])
                .spacing(1)
                .areas(area);
        let column = tui_theme::column(conversation, 104);
        let content = tui_theme::inset(column, 1, 0, 0);
        if !self.history.is_empty() || self.pending.is_some() {
            let width = usize::from(content.width).max(1);
            let paragraph = Paragraph::new(self.chat_text(width)).wrap(Wrap { trim: false });
            let total = paragraph.line_count(content.width);
            let bottom = total.saturating_sub(usize::from(content.height));
            let follow = bottom.saturating_sub(usize::from(self.scroll));
            frame.render_widget(
                paragraph.scroll((u16::try_from(follow).unwrap_or(u16::MAX), 0)),
                content,
            );
        }
        self.render_chat_palette(frame, conversation);
        let composer = tui_theme::inset(composer, 1, 0, 0);
        render_composer(
            frame,
            composer,
            "❯",
            &self.input,
            "Ask anything… type / for commands",
        );
    }

    fn chat_text(&self, width: usize) -> Text<'static> {
        let mut lines = Vec::new();
        for message in &self.history {
            for block in &message.content {
                if let ContentBlock::Text { text } = block {
                    push_message(&mut lines, &message.role, text, None, width);
                }
            }
        }
        if let Some(pending) = &self.pending {
            push_message(
                &mut lines,
                &MessageRole::User,
                &pending.request,
                None,
                width,
            );
            let elapsed = pending.started.elapsed();
            let label = format!(
                "{} responding · {:.1}s",
                tui_theme::spinner(elapsed.as_millis() as u64 / 80),
                elapsed.as_secs_f32()
            );
            let body = if pending.text.is_empty() {
                "Waiting for the first token…"
            } else {
                &pending.text
            };
            push_message(
                &mut lines,
                &MessageRole::Assistant,
                body,
                Some(&label),
                width,
            );
        }
        Text::from(lines)
    }

    fn render_chat_palette(&self, frame: &mut Frame, content_area: Rect) {
        let matches = self.chat_palette();
        if matches.is_empty() || content_area.height < 3 || content_area.width < 12 {
            return;
        }
        let selected = self.command_index.min(matches.len() - 1);
        let available_height = content_area
            .height
            .saturating_sub(1)
            .max(3)
            .min(content_area.height);
        let rows_capacity = usize::from(available_height.saturating_sub(2)).max(1);
        let start = selected.saturating_sub(rows_capacity - 1);
        let visible = matches.len().min(rows_capacity);
        let height = u16::try_from(visible + 2)
            .unwrap_or(u16::MAX)
            .min(available_height);
        let width = content_area.width.saturating_sub(4).clamp(1, 76);
        let popup = Rect {
            x: content_area.x + content_area.width.saturating_sub(width) / 2,
            y: content_area.y + content_area.height.saturating_sub(height.saturating_add(1)),
            width,
            height,
        };
        frame.render_widget(Clear, popup);
        let block = tui_theme::panel(
            "Commands",
            Some("↑↓ choose · Tab complete · Enter run"),
            true,
        );
        let inner = block.inner(popup);
        frame.render_widget(block, popup);
        if inner.width == 0 || inner.height == 0 {
            return;
        }
        let mut lines = Vec::new();
        for (offset, (command, description)) in matches
            .iter()
            .enumerate()
            .skip(start)
            .take(usize::from(inner.height))
        {
            let is_selected = offset == selected;
            let base = if is_selected {
                tui_theme::selected_row()
            } else {
                Style::default()
            };
            let marker = if is_selected {
                Span::styled("▸ ", tui_theme::accent_bold())
            } else {
                Span::raw("  ")
            };
            let command_style = if is_selected {
                tui_theme::accent_bold()
            } else {
                Style::default()
                    .fg(Color::White)
                    .add_modifier(Modifier::BOLD)
            };
            let spans = vec![
                marker,
                Span::styled(format!("{command:<14}"), command_style),
                Span::styled((*description).to_owned(), Style::default().fg(Color::Gray)),
            ];
            lines.push(tui_theme::pad_line(
                Line::from(spans).style(base),
                usize::from(inner.width),
                base,
            ));
        }
        frame.render_widget(Paragraph::new(lines), inner);
    }

    fn render_council(&self, frame: &mut Frame, area: Rect) {
        let composer_width = area.width.saturating_sub(2).max(1);
        let composer_height = composer_height(&self.council_input, composer_width, area.height);
        let [conversation, composer] =
            Layout::vertical([Constraint::Min(3), Constraint::Length(composer_height)])
                .spacing(1)
                .areas(area);
        let column = tui_theme::column(conversation, 104);
        let content = tui_theme::inset(column, 2, 0, 0);
        let trimmed = self.council_output.trim();
        let empty = trimmed.is_empty() || trimmed == "No Council discussion selected";
        if empty {
            let lines = vec![
                Line::styled("Council", tui_theme::label()),
                Line::from(""),
                Line::styled(
                    "start 1 <id>:<model> <id>:<model> -- <task>",
                    Style::default()
                        .fg(tui_theme::TEXT)
                        .add_modifier(Modifier::BOLD),
                ),
                Line::styled(
                    "Type help in the command box for all Council commands.",
                    tui_theme::muted(),
                ),
            ];
            frame.render_widget(Paragraph::new(lines), content);
        } else {
            let paragraph = Paragraph::new(Text::from(council_lines(&self.council_output)))
                .wrap(Wrap { trim: false });
            let total = paragraph.line_count(content.width);
            let bottom = total.saturating_sub(usize::from(content.height));
            let follow = bottom.saturating_sub(usize::from(self.scroll));
            frame.render_widget(
                paragraph.scroll((u16::try_from(follow).unwrap_or(u16::MAX), 0)),
                content,
            );
        }
        let composer = tui_theme::inset(composer, 1, 0, 0);
        render_composer(
            frame,
            composer,
            "❯",
            &self.council_input,
            "Type a command, or help for the list…",
        );
    }

    fn render_help(&self, frame: &mut Frame, area: Rect) {
        let lines = help_lines(area.height >= 22);
        let longest = lines.iter().map(Line::width).max().unwrap_or(0);
        let max_width = area.width.saturating_sub(4).clamp(1, 82);
        let width = u16::try_from(longest + 4)
            .unwrap_or(u16::MAX)
            .min(max_width)
            .max(1);
        let inner_width = usize::from(width.saturating_sub(4)).max(1);
        let total_lines = Paragraph::new(Text::from(lines.clone()))
            .wrap(Wrap { trim: false })
            .line_count(u16::try_from(inner_width).unwrap_or(u16::MAX));
        let max_height = area.height.saturating_sub(2).max(1);
        let height = u16::try_from(total_lines.saturating_add(2))
            .unwrap_or(u16::MAX)
            .min(max_height)
            .max(1);
        let popup = Rect {
            x: area.x + area.width.saturating_sub(width) / 2,
            y: area.y + area.height.saturating_sub(height) / 2,
            width,
            height,
        };
        frame.render_widget(Clear, popup);
        let block = tui_theme::panel("Help", Some("Esc or Enter to close"), true);
        frame.render_widget(
            Paragraph::new(lines)
                .wrap(Wrap { trim: false })
                .block(block),
            popup,
        );
    }
}

fn composer_height(editor: &Editor, width: u16, available: u16) -> u16 {
    let text_width = usize::from(width.saturating_sub(3)).max(1);
    let lines = editor.visual_lines(text_width).lines.len().max(1);
    let cap = usize::from(available.saturating_sub(6).max(1)).min(8);
    u16::try_from(lines.min(cap).max(1) + 2).unwrap_or(u16::MAX)
}

fn render_composer(
    frame: &mut Frame,
    area: Rect,
    prompt: &str,
    editor: &Editor,
    placeholder: &str,
) {
    if area.width == 0 || area.height < 3 {
        return;
    }
    let rule_top = Rect {
        x: area.x,
        y: area.y,
        width: area.width,
        height: 1,
    };
    let rule_bottom = Rect {
        x: area.x,
        y: area.y + area.height - 1,
        width: area.width,
        height: 1,
    };
    let rule = Paragraph::new(tui_theme::rule(usize::from(area.width)));
    frame.render_widget(rule.clone(), rule_top);
    frame.render_widget(rule, rule_bottom);
    let inner = Rect {
        x: area.x,
        y: area.y + 1,
        width: area.width,
        height: area.height - 2,
    };
    let prompt_span = Span::styled(format!(" {prompt} "), tui_theme::accent_bold());
    let text_width = usize::from(inner.width.saturating_sub(3)).max(1);
    if editor.is_empty() {
        let line = Line::from(vec![
            prompt_span,
            Span::styled(placeholder.to_owned(), tui_theme::muted()),
        ]);
        frame.render_widget(Paragraph::new(line), inner);
        frame.set_cursor_position((
            inner
                .x
                .saturating_add(3)
                .min(inner.right().saturating_sub(1)),
            inner.y,
        ));
        return;
    }
    let layout = editor.visual_lines(text_width);
    let visible = usize::from(inner.height).max(1);
    let scroll = layout.cursor_row.saturating_sub(visible.saturating_sub(1));
    let mut lines = Vec::new();
    for (index, line) in layout.lines.iter().enumerate().skip(scroll).take(visible) {
        let mut spans = Vec::new();
        if index == 0 {
            spans.push(prompt_span.clone());
        } else {
            spans.push(Span::raw("   "));
        }
        spans.push(Span::styled(line.clone(), tui_theme::text()));
        lines.push(Line::from(spans));
    }
    frame.render_widget(Paragraph::new(Text::from(lines)), inner);
    let x = inner
        .x
        .saturating_add(3)
        .saturating_add(u16::try_from(layout.cursor_col).unwrap_or(u16::MAX))
        .min(inner.right().saturating_sub(1));
    let row = layout
        .cursor_row
        .saturating_sub(scroll)
        .min(visible.saturating_sub(1));
    let y = inner
        .y
        .saturating_add(u16::try_from(row).unwrap_or(u16::MAX))
        .min(inner.bottom().saturating_sub(1));
    frame.set_cursor_position((x, y));
}

fn chat_palette_matches(text: &str) -> Vec<(&'static str, &'static str)> {
    if !text.starts_with('/') || text.chars().any(char::is_whitespace) {
        return Vec::new();
    }
    CHAT_COMMANDS
        .iter()
        .copied()
        .filter(|(command, _)| command.starts_with(text))
        .collect()
}

fn help_lines(full: bool) -> Vec<Line<'static>> {
    let sections: &[(&str, &[&str])] = if full {
        &[
            (
                "Navigate",
                &["/chat · /connections · /council · Ctrl+Q Quit"],
            ),
            (
                "Modes",
                &[
                    "Shift+Tab Cycle trust · auto · write · plan · council",
                    "Council mode switches to the Council screen",
                ],
            ),
            (
                "Chat",
                &[
                    "Enter Send · Ctrl+J New line · Esc Stop · Ctrl+L Clear",
                    "↑/↓ History · PgUp/PgDn Scroll · ←/→ Edit",
                ],
            ),
            (
                "Editing",
                &[
                    "Home/End Line · Ctrl+W Delete word",
                    "Ctrl+U/K Delete to line start/end",
                ],
            ),
            (
                "Connections",
                &[
                    "↑/↓ Select · Enter Use · A Add · E Edit",
                    "M Model · D Delete · Esc Back to chat",
                ],
            ),
            (
                "Council",
                &[
                    "Enter Run · empty Enter refresh · help Commands",
                    "PgUp/PgDn Scroll · Esc Back to chat",
                ],
            ),
            (
                "Commands",
                &["/help  /chat  /connections  /council  /clear  /quit"],
            ),
        ]
    } else {
        &[
            (
                "Navigate",
                &["/chat · /connections · /council · Ctrl+Q Quit"],
            ),
            (
                "Modes",
                &["Shift+Tab Cycle trust · auto · write · plan · council"],
            ),
            ("Chat", &["Enter Send · Ctrl+J Newline · Esc Stop"]),
            (
                "Connections",
                &["Enter Use · A Add · E Edit · M Model · D Delete"],
            ),
            ("Council", &["Enter Run · help Commands · Esc Back to chat"]),
            (
                "Commands",
                &["/help  /chat  /connections  /council  /clear  /quit"],
            ),
        ]
    };
    let mut lines = Vec::new();
    for (index, (title, rows)) in sections.iter().enumerate() {
        if index > 0 && full {
            lines.push(Line::from(""));
        }
        for (row_index, row) in rows.iter().enumerate() {
            let label = if row_index == 0 { *title } else { "" };
            lines.push(Line::from(vec![
                Span::styled(
                    format!("{label:<13}"),
                    if row_index == 0 {
                        tui_theme::accent_bold()
                    } else {
                        Style::default()
                    },
                ),
                Span::styled((*row).to_owned(), tui_theme::muted()),
            ]));
        }
    }
    lines
}

fn push_message(
    lines: &mut Vec<Line<'static>>,
    role: &MessageRole,
    text: &str,
    pending_label: Option<&str>,
    width: usize,
) {
    let (marker, style) = match role {
        MessageRole::User => ("❯", tui_theme::accent_bold()),
        MessageRole::Assistant => (
            "⏺",
            Style::default().fg(ACTIVE).add_modifier(Modifier::BOLD),
        ),
    };
    if let Some(pending_label) = pending_label {
        lines.push(Line::from(vec![
            Span::raw("  "),
            Span::styled(pending_label.to_owned(), Style::default().fg(ACCENT)),
        ]));
        lines.push(Line::from(""));
    }
    let cleaned = clean_text(text);
    let prefix_width = 3usize;
    let body_width = width.saturating_sub(prefix_width).max(1);
    let mut in_code = false;
    let mut first_row = true;
    for raw in cleaned.split('\n') {
        let expanded = expand_tabs(raw);
        let trimmed = expanded.trim_start();
        if trimmed.starts_with("```") {
            in_code = !in_code;
            continue;
        }
        let tokens = if in_code {
            expanded
                .chars()
                .map(|ch| (ch, tui_theme::code_block()))
                .collect::<Vec<_>>()
        } else {
            parse_inline(&expanded)
        };
        for row in wrap_styled_chars(&tokens, body_width) {
            let mut spans = Vec::new();
            if first_row {
                spans.push(Span::styled(format!(" {marker} "), style));
                first_row = false;
            } else {
                spans.push(Span::raw("   "));
            }
            let used = row.iter().map(|(ch, _)| display_width(*ch)).sum::<usize>();
            spans.extend(row_spans(row));
            if in_code {
                spans.push(Span::styled(
                    " ".repeat(body_width.saturating_sub(used)),
                    tui_theme::code_block(),
                ));
            }
            lines.push(Line::from(spans));
        }
    }
    if pending_label.is_some()
        && let Some(last) = lines.last_mut()
    {
        last.spans
            .push(Span::styled("▍", Style::default().fg(ACCENT)));
    }
    lines.push(Line::from(""));
}

fn parse_inline(line: &str) -> Vec<(char, Style)> {
    let mut inline = false;
    let mut tokens = Vec::new();
    for ch in line.chars() {
        if ch == '`' {
            inline = !inline;
            continue;
        }
        let style = if inline {
            tui_theme::inline_code()
        } else {
            tui_theme::text()
        };
        tokens.push((ch, style));
    }
    tokens
}

fn expand_tabs(line: &str) -> String {
    let mut expanded = String::new();
    let mut column = 0usize;
    for ch in line.chars() {
        if ch == '\t' {
            let spaces = 4 - column % 4;
            expanded.push_str(&" ".repeat(spaces));
            column += spaces;
        } else {
            expanded.push(ch);
            column += 1;
        }
    }
    expanded
}

fn wrap_styled_chars(tokens: &[(char, Style)], width: usize) -> Vec<Vec<(char, Style)>> {
    let width = width.max(1);
    let mut rows: Vec<Vec<(char, Style)>> = Vec::new();
    let mut current: Vec<(char, Style)> = Vec::new();
    let mut current_width = 0usize;
    let mut last_space: Option<usize> = None;
    for &(ch, style) in tokens {
        let char_width = display_width(ch);
        while current_width + char_width > width && !current.is_empty() {
            if let Some(space_index) = last_space.filter(|index| *index > 0) {
                let mut rest = current.split_off(space_index + 1);
                current.pop();
                rows.push(std::mem::take(&mut current));
                while rest.first().is_some_and(|(ch, _)| *ch == ' ') {
                    rest.remove(0);
                }
                current = rest;
            } else {
                rows.push(std::mem::take(&mut current));
            }
            current_width = current
                .iter()
                .map(|(ch, _)| display_width(*ch))
                .sum::<usize>();
            last_space = current.iter().rposition(|(ch, _)| *ch == ' ');
        }
        if ch == ' ' && current.is_empty() && !rows.is_empty() {
            continue;
        }
        if ch == ' ' {
            last_space = Some(current.len());
        }
        current_width += char_width;
        current.push((ch, style));
    }
    if !current.is_empty() || rows.is_empty() {
        rows.push(current);
    }
    rows
}

fn row_spans(row: Vec<(char, Style)>) -> Vec<Span<'static>> {
    let mut spans = Vec::new();
    let mut text = String::new();
    let mut current_style = None;
    for (ch, style) in row {
        if current_style == Some(style) {
            text.push(ch);
        } else {
            if let Some(style) = current_style {
                spans.push(Span::styled(std::mem::take(&mut text), style));
            }
            current_style = Some(style);
            text.push(ch);
        }
    }
    if let Some(style) = current_style {
        spans.push(Span::styled(text, style));
    }
    spans
}

fn display_width(ch: char) -> usize {
    Span::raw(ch.to_string()).width()
}

fn council_lines(output: &str) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    let mut saved = false;
    let mut member_text = false;
    for line in output.split('\n') {
        let raw = clean_text(line);
        if saved && raw.starts_with("  ") {
            lines.push(Line::from(vec![
                Span::raw("  "),
                Span::styled(raw.trim().to_owned(), tui_theme::muted()),
            ]));
            continue;
        }
        saved = false;
        let cleaned = raw.strip_prefix("/council ").unwrap_or(&raw);
        if raw == "Saved discussions:" {
            saved = true;
            lines.push(Line::from(""));
            lines.push(Line::styled("Saved discussions", tui_theme::muted()));
            continue;
        }
        if raw.starts_with("    ") {
            member_text = false;
            lines.push(Line::styled(
                format!("  {}", raw.trim()),
                tui_theme::muted(),
            ));
            continue;
        }
        if raw.starts_with("/council ") {
            member_text = false;
            lines.push(Line::from(vec![
                Span::raw("  "),
                Span::styled(cleaned.to_owned(), tui_theme::accent_bold()),
            ]));
            continue;
        }
        if cleaned.matches(" · ").count() >= 2 {
            member_text = false;
            let mut parts = cleaned.split(" · ");
            let id = parts.next().unwrap_or("");
            let status = parts.next().unwrap_or("");
            let rest = parts.collect::<Vec<_>>().join(" · ");
            let token = status.split_whitespace().next().unwrap_or("");
            let color = council_status_color(token);
            lines.push(Line::from(vec![
                Span::raw("  "),
                Span::styled(id.to_owned(), tui_theme::label()),
                Span::styled(" · ", tui_theme::muted()),
                Span::styled(
                    status.to_owned(),
                    Style::default().fg(color).add_modifier(Modifier::BOLD),
                ),
                Span::styled(format!(" · {rest}"), tui_theme::muted()),
            ]));
            continue;
        }
        if let Some((left, right)) = cleaned
            .split_once(" · ")
            .filter(|(left, _)| left.contains(':'))
        {
            member_text = true;
            let status = right.split_whitespace().next().unwrap_or("");
            let color = council_status_color(status);
            lines.push(Line::from(vec![
                Span::raw("  "),
                Span::styled(left.to_owned(), tui_theme::text()),
                Span::styled(" · ", tui_theme::muted()),
                Span::styled(right.to_owned(), Style::default().fg(color)),
            ]));
            continue;
        }
        if member_text && !raw.trim().is_empty() {
            lines.push(Line::styled(
                format!("    {}", raw.trim_end()),
                tui_theme::muted(),
            ));
            continue;
        }
        member_text = false;
        if raw == "Council status" || raw == "No Council discussion selected" {
            lines.push(Line::styled(raw, tui_theme::muted()));
        } else {
            lines.push(Line::styled(raw, tui_theme::text()));
        }
    }
    lines
}

fn council_status_color(status: &str) -> Color {
    match status {
        "completed" | "ready" => ACTIVE,
        "failed" => ERROR,
        "stopped" | "paused" | "stopping" => WARNING,
        "running" | "streaming" | "proposal" | "critique" | "synthesis" => ACCENT,
        _ => MUTED,
    }
}

fn terminal_error(_: io::Error) -> AccordError {
    AccordError::invalid("Cannot operate the terminal")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wraps_text_at_words_and_keeps_prefix_space() {
        let rows = wrap_styled_chars(
            &"hello wonderful world"
                .chars()
                .map(|ch| (ch, Style::default()))
                .collect::<Vec<_>>(),
            12,
        );
        let lines: Vec<String> = rows
            .into_iter()
            .map(|row| row.into_iter().map(|(ch, _)| ch).collect())
            .collect();
        assert_eq!(lines, vec!["hello", "wonderful", "world"]);
    }

    #[test]
    fn chat_palette_filters_prefixes_and_exact_commands() {
        assert_eq!(chat_palette_matches("/").len(), CHAT_COMMANDS.len());
        let commands: Vec<_> = chat_palette_matches("/c")
            .into_iter()
            .map(|(command, _)| command)
            .collect();
        assert_eq!(
            commands,
            vec!["/chat", "/connections", "/council", "/clear"]
        );
        assert!(chat_palette_matches("/h ").is_empty());
        assert!(chat_palette_matches("hello").is_empty());
        assert!(chat_palette_matches("/zzz").is_empty());
        assert_eq!(App::exact_chat_command(" /help "), Some("/help"));
        assert_eq!(App::exact_chat_command("/help me"), None);
        assert!(help_lines(true).len() > help_lines(false).len());
    }

    #[test]
    fn access_modes_cycle_and_build_prompts() {
        let order = [
            AccessMode::Trust,
            AccessMode::Auto,
            AccessMode::Write,
            AccessMode::Plan,
            AccessMode::Council,
            AccessMode::Trust,
        ];
        for pair in order.windows(2) {
            assert_eq!(pair[0].next(), pair[1]);
        }
        assert!(AccessMode::Auto.system_prompt("/tmp").is_none());
        assert!(
            AccessMode::Plan
                .system_prompt("/tmp")
                .unwrap()
                .contains("plan")
        );
        assert!(
            AccessMode::Trust
                .system_prompt("/tmp")
                .unwrap()
                .contains("/tmp")
        );
    }

    #[test]
    fn inline_code_and_wide_characters_wrap_to_width() {
        let tokens = parse_inline("a `bc` d");
        let text: String = tokens.iter().map(|(ch, _)| *ch).collect();
        assert_eq!(text, "a bc d");
        assert_eq!(
            tokens
                .iter()
                .filter(|(_, style)| *style == tui_theme::inline_code())
                .count(),
            2
        );
        let wide: Vec<(char, Style)> = "漢字漢字"
            .chars()
            .map(|ch| (ch, Style::default()))
            .collect();
        let rows = wrap_styled_chars(&wide, 4);
        let rendered: Vec<String> = rows
            .iter()
            .map(|row| row.iter().map(|(ch, _)| *ch).collect())
            .collect();
        assert_eq!(rendered, vec!["漢字", "漢字"]);
    }

    #[test]
    fn reminder_messages_render_inline_code_and_fences() {
        let mut lines = Vec::new();
        push_message(
            &mut lines,
            &MessageRole::Assistant,
            "Use `cargo test`:\n```\nline one\n```\nDone",
            None,
            40,
        );
        let text: Vec<String> = lines
            .iter()
            .map(|line| {
                line.spans
                    .iter()
                    .map(|span| span.content.as_ref())
                    .collect::<String>()
            })
            .collect();
        assert!(text.iter().any(|line| line.contains("Use cargo test:")));
        assert!(text.iter().any(|line| line.contains("line one")));
        assert!(
            lines
                .iter()
                .flat_map(|line| &line.spans)
                .any(|span| span.style == tui_theme::inline_code())
        );
        assert!(
            lines
                .iter()
                .flat_map(|line| &line.spans)
                .any(|span| span.style == tui_theme::code_block())
        );
    }
}
