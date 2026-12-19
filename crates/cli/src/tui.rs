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
    layout::{Constraint, Layout},
    style::{Color, Modifier, Style},
    text::{Line, Span, Text},
    widgets::{Paragraph, Wrap},
};
use tokio::sync::mpsc;
use zeroize::Zeroizing;

use crate::{
    connections::Store,
    terminal::{clean_text, exchange},
    terminal_council,
    tui_connections::{Settings, profile_name, protocol_name},
    tui_theme::{self, ACCENT, ACTIVE, ERROR, MUTED, Tone, WARNING},
};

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
    council_input: String,
    council_poll: Instant,
    council_live: bool,
    input: String,
    history: Vec<Message>,
    profile: Option<ConnectionProfile>,
    pending: Option<Pending>,
    scroll: u16,
    notice: Option<Notice>,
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
        council_live: false,
        profile: active,
        history: Vec::new(),
        pending: None,
        input: String::new(),
        scroll: 0,
        notice: None,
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

    fn paste(&mut self, text: &str) {
        match self.page {
            Page::Connections => self.settings.paste(text),
            Page::Chat => {
                let mut chars = text.chars().peekable();
                while let Some(ch) = chars.next() {
                    let ch = if ch == '\r' {
                        if chars.peek() == Some(&'\n') {
                            chars.next();
                        }
                        '\n'
                    } else {
                        ch
                    };
                    if ch != '\n' && ch.is_control() {
                        continue;
                    }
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
                self.set_notice("Stopping response…", Tone::Info);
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
            self.set_notice(clean_text(&error.message), Tone::Error);
        }
        false
    }

    fn open(&mut self, page: Page) -> Result<()> {
        self.clear_notice();
        self.settings.clear_message();
        self.scroll = 0;
        self.page = page;
        if page == Page::Chat && self.pending.is_none() {
            self.sync_profile()?;
        }
        if page == Page::Council {
            self.council_output =
                terminal_council::output(&mut self.council, &self.store, "status")?;
            self.council_poll = Instant::now();
            self.council_live = true;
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
            self.set_notice("Chat history cleared.", Tone::Success);
            return Ok(());
        }
        match key.code {
            KeyCode::Enter => self.send(),
            KeyCode::Esc => {
                if let Some(pending) = &self.pending {
                    pending.cancel.cancel();
                    self.set_notice("Stopping response…", Tone::Info);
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
                let operation = command.split_whitespace().next().unwrap_or("");
                self.council_output = terminal_council::output(
                    &mut self.council,
                    &self.store,
                    if command.is_empty() {
                        "status"
                    } else {
                        command
                    },
                )?;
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
        self.clear_notice();
        self.scroll = 0;
        Ok(())
    }

    fn tick(&mut self) -> bool {
        if self.page != Page::Council
            || !self.council_live
            || self.council_poll.elapsed() < Duration::from_millis(200)
        {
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
                let text = clean_text(&error.message);
                let changed = self
                    .notice
                    .as_ref()
                    .is_none_or(|notice| notice.tone != Tone::Error || notice.text != text);
                self.set_notice(text, Tone::Error);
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
        let [header, body, status, hints] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Min(8),
            Constraint::Length(1),
            Constraint::Length(1),
        ])
        .areas(frame.area());
        self.render_header(frame, header);
        match self.page {
            Page::Chat => self.render_chat(frame, body),
            Page::Connections => self.settings.render(frame, body, &self.store),
            Page::Council => self.render_council(frame, body),
        }
        self.render_status(frame, status);
        let footer = match self.page {
            Page::Chat => tui_theme::hint_bar(&[
                ("Enter", "Send"),
                ("Esc", "Stop"),
                ("PgUp/PgDn", "Scroll"),
                ("Ctrl+L", "Clear"),
            ]),
            Page::Connections => self.settings.hints(),
            Page::Council => tui_theme::hint_bar(&[
                ("Enter", "Run"),
                ("Esc", "Chat"),
                ("PgUp/PgDn", "Scroll"),
                ("help", "Commands"),
            ]),
        };
        render_hints(frame, hints, footer);
    }

    fn render_header(&self, frame: &mut Frame, area: ratatui::layout::Rect) {
        let mut spans = vec![
            Span::styled(
                " ◆ ",
                Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
            ),
            Span::styled("AccordCode", tui_theme::accent_bold()),
            Span::raw("   "),
        ];
        let tabs = [
            ("F1", "Chat", Page::Chat),
            ("F2", "Connections", Page::Connections),
            ("F3", "Council", Page::Council),
        ];
        for (index, (key, label, page)) in tabs.iter().enumerate() {
            if index > 0 {
                spans.push(Span::raw("  "));
            }
            if self.page == *page {
                spans.push(Span::styled(
                    format!(" {key} {label} "),
                    Style::default()
                        .fg(Color::Black)
                        .bg(ACCENT)
                        .add_modifier(Modifier::BOLD),
                ));
            } else {
                spans.push(Span::styled(
                    format!(" {key} "),
                    Style::default()
                        .fg(Color::Gray)
                        .add_modifier(Modifier::BOLD),
                ));
                spans.push(Span::styled(
                    format!("{label} "),
                    Style::default().fg(Color::Gray),
                ));
            }
        }
        frame.render_widget(Paragraph::new(Line::from(spans)), area);
    }

    fn render_status(&self, frame: &mut Frame, area: ratatui::layout::Rect) {
        let line = if let Some(notice) = &self.notice {
            tui_theme::status_line(&notice.text, notice.tone)
        } else if self.page == Page::Connections && !self.settings.message().is_empty() {
            tui_theme::status_line(self.settings.message(), self.settings.message_tone())
        } else {
            self.active_summary()
        };
        frame.render_widget(Paragraph::new(line), area);
    }

    fn active_summary(&self) -> Line<'static> {
        let active = self
            .store
            .selected_connection()
            .ok()
            .flatten()
            .and_then(|id| self.store.get(&id).ok().flatten());
        match active {
            Some(profile) => {
                let model = profile
                    .model_ids
                    .first()
                    .map_or_else(|| "no models".to_owned(), |model| clean_text(model));
                Line::from(vec![
                    Span::styled(" ● ", Style::default().fg(ACTIVE)),
                    Span::styled(
                        clean_text(&profile.name),
                        Style::default()
                            .fg(Color::Gray)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(
                        format!(
                            "  {} · {} · {model}",
                            profile_name(profile.client_profile),
                            protocol_name(profile.protocol)
                        ),
                        tui_theme::muted(),
                    ),
                ])
            }
            None => Line::from(Span::styled(" ○ No active connection", tui_theme::muted())),
        }
    }

    fn render_chat(&self, frame: &mut Frame, area: ratatui::layout::Rect) {
        let [content_area, composer_area] =
            Layout::vertical([Constraint::Min(3), Constraint::Length(5)])
                .spacing(1)
                .areas(area);
        let connection = match &self.profile {
            Some(profile) => format!(
                "{} · {}",
                clean_text(&profile.name),
                profile
                    .model_ids
                    .first()
                    .map_or_else(|| "no models".to_owned(), |model| clean_text(model))
            ),
            None => "No active connection".to_owned(),
        };
        let detail = if self.scroll > 0 {
            format!("{connection} · scrolled up")
        } else if self.pending.is_some() {
            format!("{connection} · responding")
        } else {
            connection
        };
        let block = tui_theme::panel("Chat", Some(&detail), false);
        let inner = block.inner(content_area);
        if self.history.is_empty() && self.pending.is_none() {
            frame.render_widget(block, content_area);
            self.render_chat_empty(frame, inner);
        } else {
            let paragraph = Paragraph::new(self.chat_text()).wrap(Wrap { trim: false });
            let total = paragraph.line_count(inner.width);
            let bottom = total.saturating_sub(usize::from(inner.height));
            let follow = bottom.saturating_sub(usize::from(self.scroll));
            frame.render_widget(
                paragraph
                    .block(block)
                    .scroll((u16::try_from(follow).unwrap_or(u16::MAX), 0)),
                content_area,
            );
        }
        let status = if self.pending.is_some() {
            "Responding · Esc to stop"
        } else {
            "Enter to send"
        };
        self.render_composer(
            frame,
            composer_area,
            "Message",
            Some(status),
            &self.input,
            "Write a message and press Enter…",
        );
    }

    fn render_chat_empty(&self, frame: &mut Frame, inner: ratatui::layout::Rect) {
        if self.profile.is_none() {
            let lines = vec![
                Line::styled("◆", tui_theme::accent_bold()),
                Line::from(""),
                Line::styled("No active connection", tui_theme::accent_bold()),
                Line::styled(
                    "Choose a saved connection or add a new one to start chatting.",
                    Style::default().fg(Color::Gray),
                ),
                Line::from(""),
                tui_theme::hint_bar(&[("F2", "Open Connections")]),
            ];
            tui_theme::centered(frame, inner, lines);
        } else {
            let lines = vec![
                Line::styled("◆", tui_theme::accent_bold()),
                Line::from(""),
                Line::styled("No messages yet", tui_theme::accent_bold()),
                Line::styled(
                    "Type a message below and press Enter to start chatting.",
                    Style::default().fg(Color::Gray),
                ),
            ];
            tui_theme::centered(frame, inner, lines);
        }
    }

    fn chat_text(&self) -> Text<'static> {
        let mut lines = Vec::new();
        for message in &self.history {
            for block in &message.content {
                if let ContentBlock::Text { text } = block {
                    push_message(&mut lines, &message.role, text, None);
                }
            }
        }
        if let Some(pending) = &self.pending {
            push_message(&mut lines, &MessageRole::User, &pending.request, None);
            let body = if pending.text.is_empty() {
                "Waiting for the first token…"
            } else {
                &pending.text
            };
            push_message(
                &mut lines,
                &MessageRole::Assistant,
                body,
                Some("responding…"),
            );
        }
        Text::from(lines)
    }

    fn render_council(&self, frame: &mut Frame, area: ratatui::layout::Rect) {
        let [content_area, composer_area] =
            Layout::vertical([Constraint::Min(3), Constraint::Length(5)])
                .spacing(1)
                .areas(area);
        let trimmed = self.council_output.trim();
        let empty = trimmed.is_empty() || trimmed == "No Council discussion selected";
        let detail = if self.scroll > 0 {
            "scrolled up".to_owned()
        } else if trimmed.starts_with('{') {
            "Full transcript".to_owned()
        } else if empty {
            "No discussion yet".to_owned()
        } else {
            "Discussion status".to_owned()
        };
        let block = tui_theme::panel("Council", Some(&detail), false);
        let inner = block.inner(content_area);
        if empty {
            frame.render_widget(block, content_area);
            let lines = vec![
                Line::styled("◆", tui_theme::accent_bold()),
                Line::from(""),
                Line::styled("Start a structured discussion", tui_theme::accent_bold()),
                Line::styled(
                    "Pick 2–4 connections on the F2 screen; the first participant leads.",
                    Style::default().fg(Color::Gray),
                ),
                Line::from(""),
                Line::styled(
                    "start 1 <id>:<model> <id>:<model> -- <task>",
                    Style::default()
                        .fg(Color::White)
                        .add_modifier(Modifier::BOLD),
                ),
                Line::styled(
                    "Type help in the command box for all Council commands.",
                    tui_theme::muted(),
                ),
            ];
            tui_theme::centered(frame, inner, lines);
        } else {
            let paragraph = Paragraph::new(Text::from(council_lines(&self.council_output)))
                .wrap(Wrap { trim: false });
            let total = paragraph.line_count(inner.width);
            let bottom = total.saturating_sub(usize::from(inner.height));
            let follow = bottom.saturating_sub(usize::from(self.scroll));
            frame.render_widget(
                paragraph
                    .block(block)
                    .scroll((u16::try_from(follow).unwrap_or(u16::MAX), 0)),
                content_area,
            );
        }
        self.render_composer(
            frame,
            composer_area,
            "Council command",
            Some("Enter run · empty Enter refresh"),
            &self.council_input,
            "help · start 1 <id>:<model> <id>:<model> -- <task>",
        );
    }

    fn render_composer(
        &self,
        frame: &mut Frame,
        area: ratatui::layout::Rect,
        title: &str,
        detail: Option<&str>,
        input: &str,
        placeholder: &str,
    ) {
        let block = tui_theme::panel(title, detail, true);
        let inner = block.inner(area);
        if inner.width == 0 || inner.height == 0 {
            frame.render_widget(block, area);
            return;
        }
        let text = if input.is_empty() {
            Text::from(Line::from(Span::styled(
                placeholder.to_owned(),
                tui_theme::muted(),
            )))
        } else {
            Text::from(
                input
                    .split('\n')
                    .map(|line| Line::from(line.to_owned()))
                    .collect::<Vec<Line<'static>>>(),
            )
        };
        let paragraph = Paragraph::new(text).wrap(Wrap { trim: false });
        let total = paragraph.line_count(inner.width);
        let visible = usize::from(inner.height);
        let scroll = total.saturating_sub(visible);
        frame.render_widget(
            paragraph
                .block(block)
                .scroll((u16::try_from(scroll).unwrap_or(u16::MAX), 0)),
            area,
        );
        let (column, row) = if input.is_empty() {
            (0, 0)
        } else {
            let last = input.rsplit('\n').next().unwrap_or("");
            let column = Line::from(last).width() % usize::from(inner.width);
            (
                column,
                total
                    .saturating_sub(1)
                    .saturating_sub(scroll)
                    .min(visible - 1),
            )
        };
        frame.set_cursor_position((
            inner
                .x
                .saturating_add(u16::try_from(column).unwrap_or(0))
                .min(inner.right().saturating_sub(1)),
            inner
                .y
                .saturating_add(u16::try_from(row).unwrap_or(0))
                .min(inner.bottom().saturating_sub(1)),
        ));
    }
}

fn render_hints(frame: &mut Frame, area: ratatui::layout::Rect, left: Line<'static>) {
    let right = Line::from(vec![
        Span::styled(
            "Ctrl+Q",
            Style::default()
                .fg(Color::Gray)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(" Quit ", tui_theme::muted()),
    ]);
    let left_width = left.width();
    let right_width = right.width();
    let mut spans = left.spans;
    if left_width + right_width + 2 <= usize::from(area.width) {
        spans.push(Span::raw(
            " ".repeat(usize::from(area.width) - left_width - right_width),
        ));
        spans.extend(right.spans);
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}

fn push_message(
    lines: &mut Vec<Line<'static>>,
    role: &MessageRole,
    text: &str,
    pending_label: Option<&str>,
) {
    let (marker, label, style) = match role {
        MessageRole::User => ("●", "You", tui_theme::accent_bold()),
        MessageRole::Assistant => (
            "◆",
            "Assistant",
            Style::default().fg(ACTIVE).add_modifier(Modifier::BOLD),
        ),
    };
    let mut header = vec![
        Span::styled(format!("  {marker} "), style),
        Span::styled(label.to_owned(), style),
    ];
    if let Some(pending_label) = pending_label {
        header.push(Span::styled(
            format!("  {pending_label}"),
            tui_theme::muted(),
        ));
    }
    lines.push(Line::from(header));
    let cleaned = clean_text(text);
    for line in cleaned.split('\n') {
        lines.push(Line::from(format!("    {line}")));
    }
    if pending_label.is_some()
        && let Some(last) = lines.last_mut()
    {
        last.spans
            .push(Span::styled("▍", Style::default().fg(ACCENT)));
    }
    lines.push(Line::from(""));
}

fn council_lines(output: &str) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    let mut saved = false;
    for line in output.split('\n') {
        let raw = clean_text(line);
        if saved && raw.starts_with("  ") {
            lines.push(Line::from(vec![
                Span::raw("  "),
                Span::styled(raw.trim().to_owned(), Style::default().fg(Color::Gray)),
            ]));
            continue;
        }
        saved = false;
        let (line, is_command) = match raw.strip_prefix("/council ") {
            Some(command) => (command.to_owned(), true),
            None => (raw, false),
        };
        if line == "Saved discussions:" {
            saved = true;
            lines.push(Line::styled("Saved discussions", tui_theme::label()));
        } else if line == "Council status" || line == "No Council discussion selected" {
            lines.push(Line::styled(line, Style::default().fg(Color::Gray)));
        } else if is_command {
            lines.push(Line::styled(format!("  {line}"), tui_theme::accent_bold()));
        } else if line.matches(" · ").count() >= 2 {
            let status = line
                .split(" · ")
                .nth(1)
                .and_then(|part| part.split_whitespace().next())
                .unwrap_or("");
            let color = council_status_color(status);
            lines.push(Line::styled(
                line,
                Style::default().fg(color).add_modifier(Modifier::BOLD),
            ));
        } else if let Some((left, right)) = line
            .split_once(" · ")
            .filter(|(left, _)| left.contains(':'))
        {
            let status = right.split_whitespace().next().unwrap_or("");
            let color = council_status_color(status);
            lines.push(Line::from(vec![
                Span::styled(
                    format!("  {left}"),
                    Style::default()
                        .fg(Color::White)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(" · ", tui_theme::muted()),
                Span::styled(
                    right.to_owned(),
                    Style::default().fg(color).add_modifier(Modifier::BOLD),
                ),
            ]));
        } else {
            lines.push(Line::from(line));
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
