use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, VecDeque},
    io::{self, Write},
    path::Path,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use accordcode_connections::SecretToolStore;
use accordcode_domain::{
    AccordError, Cancellation, ConnectionId, ConnectionProfile, ConnectionStore, ContentBlock,
    ErrorKind, Message, MessageRole, ModelRef, ReasoningEffort, Result,
};
use accordcode_gateway::HttpModelTransport;
use ratatui::{
    DefaultTerminal, Frame,
    buffer::Buffer,
    crossterm::{
        event::{KeyCode, KeyEvent, KeyModifiers},
        terminal::size as terminal_size,
    },
    layout::{Constraint, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span, Text},
    widgets::{Clear, Paragraph, Wrap},
};
use tokio::sync::mpsc;
use tokio::sync::oneshot;
use zeroize::Zeroizing;

use crate::{
    agent::{self, AgentEvent, AgentResult, AgentRun, Budget, PermissionPolicy, PermissionReply},
    commands,
    config::{AppConfig, ConfigStore},
    connections::Store,
    council_engine::{self, CouncilEvent, CouncilMode, CouncilRequest, CouncilSummary},
    session::SessionMeta,
    session::{
        CouncilToolTrace, ResponseMetrics, SessionEvent, SessionLog, SessionState, SessionStore,
        TranscriptEntry, TranscriptKind, new_session_id, truncate_trace_output, unix_seconds,
    },
    terminal::clean_text,
    terminal_input::{
        InputEvent, MouseButton, MouseInput, MouseKind, TerminalModes, spawn_input_thread,
    },
    tools::TodoItem,
    tui_connections::{Settings, profile_name},
    tui_input::{Editor, INPUT_LIMIT, graphemes},
    tui_theme::{self, ACCENT, ACTIVE, ERROR, MUTED, TEXT, Tone, WARNING},
};

#[path = "tui_layout.rs"]
pub(crate) mod tui_layout;

const MAX_INPUT_HISTORY: usize = 50;
const MAX_QUEUED_MESSAGES: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AccessMode {
    Auto,
    Write,
    Plan,
}

impl AccessMode {
    fn next(self) -> Self {
        match self {
            Self::Auto => Self::Write,
            Self::Write => Self::Plan,
            Self::Plan => Self::Auto,
        }
    }

    fn line(self, shortcut: &str) -> Line<'static> {
        let text = match self {
            Self::Auto => "auto mode on",
            Self::Write => "Confirm edits",
            Self::Plan => "plan mode on",
        };
        Line::from(vec![
            Span::styled("⏵⏵ ", tui_theme::accent_bold()),
            Span::styled(
                text.to_owned(),
                Style::default()
                    .fg(tui_theme::TEXT)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(format!(" ({shortcut} to cycle)"), tui_theme::muted()),
        ])
    }

    fn label(self) -> &'static str {
        match self {
            Self::Auto => "auto mode on",
            Self::Write => "Confirm edits",
            Self::Plan => "plan mode on",
        }
    }

    fn council_mode(self) -> CouncilMode {
        match self {
            Self::Auto => CouncilMode::Auto,
            Self::Write => CouncilMode::Write,
            Self::Plan => CouncilMode::Plan,
        }
    }

    fn system_prompt(self, _cwd: &str) -> Option<String> {
        match self {
            Self::Auto => None,
            Self::Write => Some(
                "Write mode: inspect files and modify them with edit_file, apply_patch, write_file, delete_file and move_file. Use bash for shell commands. Wait for actual tool results before reporting success."
                    .to_owned(),
            ),
            Self::Plan => Some(
                "Plan mode: respond with a concise, ordered implementation plan and key trade-offs. Do not write full implementation code unless explicitly asked."
                    .to_owned(),
            ),
        }
    }

    fn allowed_tools(self) -> Option<Vec<String>> {
        match self {
            Self::Write => Some(
                [
                    "read_file",
                    "read_files",
                    "file_outline",
                    "file_stat",
                    "git_inspect",
                    "bash",
                    "edit_file",
                    "apply_patch",
                    "write_file",
                    "delete_file",
                    "move_file",
                    "glob",
                    "grep",
                    "todo_write",
                ]
                .into_iter()
                .map(str::to_owned)
                .collect(),
            ),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Page {
    Chat,
    Connections,
    Council,
    ArenaView,
    Sessions,
}

#[allow(clippy::large_enum_variant)]
enum CouncilReply {
    Event(CouncilEvent),
    Done(Result<CouncilSummary>),
}

enum StartupAction {
    Chat(String),
    Council {
        prompt: String,
        budget: Option<String>,
    },
}

struct CouncilRun {
    cancel: Cancellation,
    phase_cancel: Arc<Mutex<Option<Cancellation>>>,
    replies: mpsc::UnboundedReceiver<CouncilReply>,
}

#[derive(Clone, Default)]
struct PhaseView {
    role: String,
    phase: String,
    model: String,
    status: String,
    text: String,
    reasoning: String,
    reasoning_break: bool,
    tools: Vec<CouncilToolTrace>,
    metrics: Option<ResponseMetrics>,
    started_at: Option<Instant>,
}

#[derive(Default)]
struct CouncilView {
    phases: Vec<PhaseView>,
    current: Option<usize>,
    diff: String,
    report: String,
    running: bool,
    ok: bool,
    task: String,
}

enum Reply {
    Accepted(SessionEvent),
    Event(AgentEvent),
    Done(Result<AgentResult>),
}

struct PermissionPrompt {
    tool: String,
    description: String,
    pattern: String,
    one_time: bool,
    reply: Option<oneshot::Sender<PermissionReply>>,
}

type CompactResult = (String, Vec<Message>, usize);

struct Pending {
    request: String,
    text: String,
    reasoning: String,
    cancel: Cancellation,
    replies: mpsc::UnboundedReceiver<Reply>,
    started: Instant,
    generated_chars: u64,
    chunks: VecDeque<(Instant, usize)>,
    metrics: Option<ResponseMetrics>,
}

impl Drop for Pending {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

struct Notice {
    text: String,
    tone: Tone,
    created: Instant,
}

#[derive(Clone, Debug)]
struct Selection {
    page: Page,
    anchor: (usize, usize),
    end: (usize, usize),
}

#[derive(Default)]
struct SelectView {
    page: Option<Page>,
    x: u16,
    y: u16,
    width: u16,
    height: u16,
    scroll: usize,
    lines: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum CollapseKey {
    AssistantReasoning(usize),
    AssistantTool(usize, usize),
    ToolResult(usize),
    FullOutput(usize),
    TurnActions(usize),
    PendingReasoning,
    CouncilReasoning(usize),
    CouncilTools(usize),
    CouncilChatReasoning(usize),
    CouncilChatTools(usize),
}

#[derive(Clone, Debug)]
enum ClickAction {
    Toggle(CollapseKey),
    PaletteCommand(String),
    Permission(PermissionReply),
    PermissionCancel,
    CycleMode,
    CycleReasoning,
    OpenConnections,
    OpenContext,
    OpenCost,
    CloseHelp,
    TrustAccept,
    TrustDecline,
    ModelChoice(usize),
    SessionSelect(usize),
    SessionsArchived,
    SessionArchive,
    SessionsRefresh,
    QueueEdit(usize),
    QueueRemove(usize),
    ToggleSessions,
    DiffFile(usize),
}

#[derive(Clone, Debug)]
struct ModelChoice {
    connection_id: ConnectionId,
    connection_name: String,
    model_id: String,
    free: bool,
}

struct ModelPicker {
    choices: Vec<ModelChoice>,
    filtered: Vec<usize>,
    query: String,
    selected: usize,
    current_connection: Option<String>,
    current_model: Option<String>,
}

impl ModelPicker {
    fn new(
        choices: Vec<ModelChoice>,
        current_connection: Option<String>,
        current_model: Option<String>,
    ) -> Self {
        let mut picker = Self {
            choices,
            filtered: Vec::new(),
            query: String::new(),
            selected: 0,
            current_connection,
            current_model,
        };
        picker.refilter(None);
        picker
    }

    fn refilter(&mut self, preferred_choice: Option<usize>) {
        let tokens: Vec<String> = self
            .query
            .to_lowercase()
            .split_whitespace()
            .map(str::to_owned)
            .collect();
        self.filtered = self
            .choices
            .iter()
            .enumerate()
            .filter(|(_, choice)| {
                if tokens.is_empty() {
                    return true;
                }
                let haystack =
                    format!("{} {}", choice.connection_name, choice.model_id).to_lowercase();
                tokens
                    .iter()
                    .all(|token| fuzzy_subsequence(token, &haystack))
            })
            .map(|(index, _)| index)
            .collect();
        self.selected = preferred_choice
            .and_then(|choice| self.filtered.iter().position(|index| *index == choice))
            .unwrap_or(0)
            .min(self.filtered.len().saturating_sub(1));
    }

    fn selected_choice(&self) -> Option<ModelChoice> {
        self.filtered
            .get(self.selected)
            .and_then(|index| self.choices.get(*index))
            .cloned()
    }

    fn is_current(&self, choice: &ModelChoice) -> bool {
        self.current_connection.as_deref() == Some(choice.connection_id.as_str())
            && self.current_model.as_deref() == Some(choice.model_id.as_str())
    }
}

enum PreviewRole {
    User,
    Assistant,
    Council { role: String, status: String },
}

struct PreviewMessage {
    role: PreviewRole,
    text: String,
}

struct SessionPreview {
    meta: SessionMeta,
    messages: Vec<PreviewMessage>,
    omitted: usize,
    todo_count: usize,
}

impl SessionPreview {
    fn from_state(meta: SessionMeta, state: SessionState) -> Self {
        let mut messages = Vec::new();
        for entry in &state.transcript {
            match &entry.kind {
                TranscriptKind::User(text) => messages.push(PreviewMessage {
                    role: PreviewRole::User,
                    text: text.clone(),
                }),
                TranscriptKind::Assistant { text, .. } if !text.trim().is_empty() => {
                    messages.push(PreviewMessage {
                        role: PreviewRole::Assistant,
                        text: text.clone(),
                    });
                }
                TranscriptKind::Council {
                    role,
                    phase,
                    status,
                    text,
                    ..
                } if status != "running"
                    && (!text.trim().is_empty()
                        || matches!(status.as_str(), "cancelled" | "failed")) =>
                {
                    let formatted = if text.trim().is_empty() {
                        "(no output)".to_owned()
                    } else {
                        format_council_phase_markdown(phase, text)
                            .replace("**", "")
                            .replace('`', "")
                    };
                    messages.push(PreviewMessage {
                        role: PreviewRole::Council {
                            role: role.clone(),
                            status: status.clone(),
                        },
                        text: formatted,
                    });
                }
                _ => {}
            }
        }
        let keep = 8usize;
        let omitted = messages.len().saturating_sub(keep);
        if omitted > 0 {
            messages = messages.split_off(omitted);
        }
        Self {
            meta,
            messages,
            omitted,
            todo_count: state.todos.len(),
        }
    }

    fn from_meta(meta: SessionMeta) -> Self {
        Self {
            meta,
            messages: Vec::new(),
            omitted: 0,
            todo_count: 0,
        }
    }
}

#[derive(Default)]
struct SessionBrowser {
    archived: bool,
    all: Vec<SessionMeta>,
    filtered: Vec<usize>,
    query: String,
    selected: usize,
    preview: Option<SessionPreview>,
    preview_id: Option<String>,
}

impl SessionBrowser {
    fn refilter(&mut self, reset_selection: bool) {
        let tokens: Vec<String> = self
            .query
            .to_lowercase()
            .split_whitespace()
            .map(str::to_owned)
            .collect();
        self.filtered = self
            .all
            .iter()
            .enumerate()
            .filter(|(_, meta)| {
                if tokens.is_empty() {
                    return true;
                }
                let kind = if meta.has_council { "council" } else { "chat" };
                let haystack = format!(
                    "{} {} {} {} {}",
                    meta.first_message, meta.id, meta.cwd, meta.model, kind
                )
                .to_lowercase();
                tokens
                    .iter()
                    .all(|token| fuzzy_subsequence(token, &haystack))
            })
            .map(|(index, _)| index)
            .collect();
        if reset_selection {
            self.selected = 0;
        } else {
            self.selected = self.selected.min(self.filtered.len().saturating_sub(1));
        }
    }

    fn selected_meta(&self) -> Option<&SessionMeta> {
        self.filtered
            .get(self.selected)
            .and_then(|index| self.all.get(*index))
    }
}

#[derive(Clone, Debug)]
struct HitRegion {
    rect: Rect,
    action: ClickAction,
}

struct RenderLine {
    line: Line<'static>,
    action: Option<ClickAction>,
}

struct App {
    preferences: tui_theme::Preferences,
    page: Page,
    settings: Settings,
    store: Arc<Store>,
    transport: Arc<HttpModelTransport<SecretToolStore>>,
    council_input: Editor,
    input: Editor,
    input_history: Vec<String>,
    history_index: Option<usize>,
    history_draft: String,
    command_index: usize,
    skill_choices: RefCell<Option<Vec<crate::skills::Skill>>>,
    help_open: bool,
    help_scroll: u16,
    help_max_scroll: Cell<u16>,
    quit_requested: bool,
    history: Vec<Message>,
    profile: Option<ConnectionProfile>,
    pending: Option<Pending>,
    queued_messages: VecDeque<String>,
    permission_prompt: Option<PermissionPrompt>,
    scroll: u16,
    notice: Option<Notice>,
    anim_poll: Instant,
    cwd: String,
    mode: AccessMode,
    session_store: SessionStore,
    session: Arc<SessionLog>,
    session_state: SessionState,
    config_store: Arc<ConfigStore>,
    config: AppConfig,
    todos: Arc<Mutex<Vec<TodoItem>>>,
    budget: Arc<Mutex<Budget>>,
    turn: u64,
    refresh_rx: Option<mpsc::UnboundedReceiver<Result<String>>>,
    council_run: Option<CouncilRun>,
    council_view: CouncilView,
    council_output_scroll: u16,
    council_workspace: Cell<bool>,
    refresh_tx: Option<mpsc::UnboundedSender<Result<String>>>,
    diff_panel: bool,
    diff_text: String,
    diff_files: Vec<String>,
    diff_selected: usize,
    diff_selected_path: Option<String>,
    memory_editor: Option<Editor>,
    compact_rx: Option<mpsc::UnboundedReceiver<Result<CompactResult>>>,
    doctor_rx: Option<mpsc::UnboundedReceiver<Result<String>>>,
    plugins_rx: Option<oneshot::Receiver<Result<String>>>,
    selection: Option<Selection>,
    dragging: bool,
    last_click: Option<(Instant, u16, u16, u8)>,
    select_view: RefCell<SelectView>,
    clipboard_local: String,
    expanded: RefCell<HashMap<CollapseKey, bool>>,
    hit_regions: RefCell<Vec<HitRegion>>,
    permission_focus: usize,
    trust_prompt: bool,
    trust_focus: usize,
    startup_action: Option<StartupAction>,
    model_picker: Option<ModelPicker>,
    session_browser: SessionBrowser,
    sessions_sidebar: bool,
    sidebar_area: Cell<Rect>,
    pending_click: Option<ClickAction>,
    pending_connections_click: Option<(u16, u16)>,
}

pub async fn run(storage: &Path, options: crate::LaunchOptions) -> Result<()> {
    let preferences = tui_theme::Preferences::load()?;
    let store = Arc::new(Store::open(storage, SecretToolStore::default())?);
    let active = store
        .selected_connection()?
        .map(|id| store.get(&id))
        .transpose()?
        .flatten();
    let mut config_store = ConfigStore::open(storage)?;
    config_store.tool_limit = options.tools.clone();
    config_store.access = options.access.clone();
    let config_store = Arc::new(config_store);
    let session_store = SessionStore::open(storage)?;
    let cwd = std::env::current_dir()
        .map(|path| path.display().to_string())
        .unwrap_or_else(|_| ".".to_owned());
    let config = config_store.load_for(Path::new(&cwd))?;
    let trust_prompt = !config.is_directory_trusted(Path::new(&cwd));
    let resume_id = match options.resume.as_deref() {
        Some("continue") | Some("--continue") => session_store.latest_id()?,
        Some(id) if !id.is_empty() => Some(id.to_owned()),
        _ => None,
    };
    let (session, session_state) = if let Some(id) = resume_id {
        let (log, state) = session_store.load(&id)?;
        (Arc::new(log), state)
    } else {
        let session_id = options.session_id.clone().unwrap_or_else(new_session_id);
        let session = Arc::new(
            session_store.create(
                &session_id,
                &cwd,
                active.as_ref().map_or("", |profile| profile.id.as_str()),
                active
                    .as_ref()
                    .and_then(|profile| profile.model_ids.first())
                    .map_or("", String::as_str),
            )?,
        );
        let mut state = SessionState::new(session_id);
        if let Ok((_, loaded)) = session_store.load(&session.id) {
            state = loaded;
        }
        (session, state)
    };
    if let Some(name) = options.session_name.clone() {
        session_store.update_preferences(&session.id, Some(Some(name)), None)?;
    }
    let initial_turn = session_state.turn;
    let mut app = App {
        preferences,
        page: if options.arena {
            Page::Council
        } else if active.is_some() {
            Page::Chat
        } else {
            Page::Connections
        },
        settings: Settings::new(),
        transport: Arc::new(HttpModelTransport::new(Arc::clone(&store))?),
        store,
        council_input: Editor::new(),
        input: Editor::new(),
        input_history: input_history_from_session(&session_state),
        history_index: None,
        history_draft: String::new(),
        command_index: 0,
        skill_choices: RefCell::default(),
        help_open: false,
        help_scroll: 0,
        help_max_scroll: Cell::new(0),
        quit_requested: false,
        profile: active,
        history: session_state.history.clone(),
        pending: None,
        queued_messages: VecDeque::new(),
        permission_prompt: None,
        scroll: 0,
        notice: None,
        anim_poll: Instant::now(),
        cwd,
        mode: if options.plan {
            AccessMode::Plan
        } else if options.write_mode {
            AccessMode::Write
        } else {
            AccessMode::Auto
        },
        session_store,
        session,
        session_state,
        config_store,
        config,
        todos: Arc::new(Mutex::new(Vec::new())),
        budget: Arc::new(Mutex::new(Budget::empty())),
        turn: initial_turn,
        refresh_rx: None,
        council_run: None,
        council_view: CouncilView::default(),
        council_output_scroll: 0,
        council_workspace: Cell::new(false),
        refresh_tx: None,
        diff_panel: false,
        diff_text: String::new(),
        diff_files: Vec::new(),
        diff_selected: 0,
        diff_selected_path: None,
        memory_editor: None,
        compact_rx: None,
        doctor_rx: None,
        plugins_rx: None,
        selection: None,
        dragging: false,
        last_click: None,
        select_view: RefCell::new(SelectView::default()),
        clipboard_local: String::new(),
        expanded: RefCell::new(HashMap::new()),
        hit_regions: RefCell::new(Vec::new()),
        permission_focus: 0,
        trust_prompt,
        trust_focus: 0,
        startup_action: None,
        model_picker: None,
        session_browser: SessionBrowser::default(),
        sessions_sidebar: false,
        sidebar_area: Cell::new(Rect::default()),
        pending_click: None,
        pending_connections_click: None,
    };
    let (refresh_tx, refresh_rx) = mpsc::unbounded_channel();
    app.refresh_rx = Some(refresh_rx);
    app.refresh_tx = Some(refresh_tx.clone());
    crate::models::spawn_startup_refresh(
        Arc::clone(&app.store),
        Arc::clone(&app.config_store),
        refresh_tx,
    );
    let mut app = app;
    app.history = app.session_state.history.clone();
    *app.todos.lock().unwrap() = app.session_state.todos.clone();
    if let Some(budget) = options.budget.clone() {
        match Budget::parse(&budget) {
            Ok(parsed) => app.budget = Arc::new(Mutex::new(parsed)),
            Err(error) => app.set_notice(clean_text(&error.message), Tone::Error),
        }
    }
    if options.arena {
        if let Some(prompt) = options
            .prompt
            .clone()
            .filter(|prompt| !prompt.trim().is_empty())
        {
            app.startup_action = Some(StartupAction::Council {
                prompt,
                budget: options.budget.clone(),
            });
        }
    } else if let Some(prompt) = options
        .prompt
        .clone()
        .filter(|prompt| !prompt.trim().is_empty())
    {
        app.startup_action = Some(StartupAction::Chat(prompt));
    }
    if options.resume_picker
        && let Err(error) = app.open_sessions()
    {
        app.set_notice(clean_text(&error.message), Tone::Error);
    }
    if !app.trust_prompt {
        app.run_startup_action();
    }
    let mut terminal = ratatui::try_init().map_err(terminal_error)?;
    let modes = TerminalModes::enable(true);
    if modes.shift_enter_hint {
        app.set_notice(
            "Shift+Enter недоступен в этом терминале, используй Ctrl+J",
            Tone::Warning,
        );
    }
    let (input_sender, input_events) = mpsc::unbounded_channel();
    spawn_input_thread(input_sender);
    let result = event_loop(&mut terminal, &mut app, input_events).await;
    drop(modes);
    let restored = ratatui::try_restore().map_err(terminal_error);
    result.and(restored)
}

async fn event_loop(
    terminal: &mut DefaultTerminal,
    app: &mut App,
    mut input_events: mpsc::UnboundedReceiver<InputEvent>,
) -> Result<()> {
    let mut dirty = true;
    let mut deferred = VecDeque::new();
    let mut last_size = terminal_size().unwrap_or((0, 0));
    loop {
        if app.collect() || app.collect_council() || app.tick() || dirty {
            terminal
                .draw(|frame| {
                    app.render(frame);
                    app.preferences.apply(frame.buffer_mut());
                })
                .map_err(terminal_error)?;
            dirty = false;
        }
        if let Ok(size) = terminal_size()
            && size != last_size
        {
            last_size = size;
            app.selection = None;
            app.pending_click = None;
            app.pending_connections_click = None;
            app.dragging = false;
            dirty = true;
            continue;
        }
        let mut handled = false;
        while let Some(event) = deferred
            .pop_front()
            .or_else(|| input_events.try_recv().ok())
        {
            handled = true;
            match event {
                InputEvent::Key(key) => {
                    let key = if app.trust_prompt || app.permission_prompt.is_some() {
                        key
                    } else {
                        app.preferences.key(key)
                    };
                    let result =
                        interruptible_key(app.key(key), &mut input_events, &mut deferred).await;
                    match result {
                        Some(true) => return Ok(()),
                        None => {
                            app.key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL))
                                .await;
                            return Ok(());
                        }
                        Some(false) => {}
                    }
                }
                InputEvent::Paste(text) => {
                    app.paste(&Zeroizing::new(text));
                }
                InputEvent::Mouse(mouse) => {
                    app.mouse(mouse);
                }
            }
            if app.quit_requested {
                return Ok(());
            }
            dirty = true;
        }
        if handled {
            tokio::task::yield_now().await;
        } else {
            tokio::time::sleep(Duration::from_millis(24)).await;
        }
    }
}

async fn interruptible_key<F: std::future::Future<Output = bool>>(
    future: F,
    input_events: &mut mpsc::UnboundedReceiver<InputEvent>,
    deferred: &mut VecDeque<InputEvent>,
) -> Option<bool> {
    tokio::pin!(future);
    loop {
        tokio::select! {
            result = &mut future => return Some(result),
            event = input_events.recv() => match event {
                Some(InputEvent::Key(key)) if is_quit_key(key) => return None,
                Some(event) => deferred.push_back(event),
                None => return Some(future.await),
            }
        }
    }
}

fn is_quit_key(key: KeyEvent) -> bool {
    key.modifiers.contains(KeyModifiers::CONTROL)
        && (matches!(key.code, KeyCode::Char('q' | 'Q'))
            || (matches!(key.code, KeyCode::Char('c' | 'C'))
                && !key.modifiers.contains(KeyModifiers::SHIFT)))
}

impl App {
    fn set_notice(&mut self, text: impl Into<String>, tone: Tone) {
        self.notice = Some(Notice {
            text: text.into(),
            tone,
            created: Instant::now(),
        });
    }

    fn clear_notice(&mut self) {
        self.notice = None;
    }

    fn record_view(&self, page: Page, area: Rect, scroll: usize, lines: &[Line<'static>]) {
        let plain = lines.iter().map(line_plain).collect::<Vec<_>>();
        *self.select_view.borrow_mut() = SelectView {
            page: Some(page),
            x: area.x,
            y: area.y,
            width: area.width,
            height: area.height,
            scroll,
            lines: plain,
        };
    }

    fn add_hit(&self, rect: Rect, action: ClickAction) {
        if rect.width > 0 && rect.height > 0 {
            self.hit_regions
                .borrow_mut()
                .push(HitRegion { rect, action });
        }
    }

    fn click_action_at(&self, column: u16, row: u16) -> Option<ClickAction> {
        let regions = self.hit_regions.borrow();
        regions
            .iter()
            .rev()
            .find(|region| {
                column >= region.rect.x
                    && column < region.rect.x.saturating_add(region.rect.width)
                    && row >= region.rect.y
                    && row < region.rect.y.saturating_add(region.rect.height)
            })
            .map(|region| region.action.clone())
    }

    fn block_expanded(&self, key: &CollapseKey) -> bool {
        let expanded = self.expanded.borrow();
        if let Some(value) = expanded.get(key) {
            return *value;
        }
        match key {
            CollapseKey::PendingReasoning
            | CollapseKey::CouncilReasoning(_)
            | CollapseKey::CouncilChatReasoning(_) => true,
            CollapseKey::CouncilTools(index) => {
                self.page == Page::Council
                    && self.council_view.current == Some(*index)
                    && self
                        .council_view
                        .phases
                        .get(*index)
                        .is_some_and(|phase| phase.status == "running")
            }
            _ => false,
        }
    }

    fn toggle_block(&mut self, key: CollapseKey) {
        let current = self.block_expanded(&key);
        self.expanded.borrow_mut().insert(key, !current);
    }

    fn mouse_inside(&self, column: u16, row: u16) -> Option<(usize, usize)> {
        let view = self.select_view.borrow();
        if view.page != Some(self.page) || view.lines.is_empty() {
            return None;
        }
        if row < view.y || row >= view.y.saturating_add(view.height) {
            return None;
        }
        if column < view.x || column >= view.x.saturating_add(view.width) {
            return None;
        }
        let line = view.scroll + usize::from(row - view.y);
        if line >= view.lines.len() {
            return None;
        }
        let target = usize::from(column - view.x);
        let col = visual_column_to_char(&view.lines[line], target);
        Some((line, col))
    }

    fn mouse_clamped(&self, column: u16, row: u16) -> Option<(usize, usize)> {
        let view = self.select_view.borrow();
        if view.page != Some(self.page) || view.lines.is_empty() {
            return None;
        }
        let row = row
            .max(view.y)
            .min(view.y.saturating_add(view.height).saturating_sub(1));
        let line = (view.scroll + usize::from(row.saturating_sub(view.y)))
            .min(view.lines.len().saturating_sub(1));
        let target = usize::from(column.saturating_sub(view.x));
        let col = visual_column_to_char(&view.lines[line], target);
        Some((line, col))
    }

    fn selection_text(&self) -> Option<String> {
        let selection = self.selection.as_ref()?;
        let view = self.select_view.borrow();
        if view.lines.is_empty() || selection.page != self.page {
            return None;
        }
        let (mut start, mut end) = (selection.anchor, selection.end);
        if start > end {
            std::mem::swap(&mut start, &mut end);
        }
        start.0 = start.0.min(view.lines.len() - 1);
        end.0 = end.0.min(view.lines.len() - 1);
        if start == end {
            return None;
        }
        let mut out = String::new();
        for line_index in start.0..=end.0 {
            let line = &view.lines[line_index];
            let chars: Vec<char> = line.chars().collect();
            let from = if line_index == start.0 {
                start.1.min(chars.len())
            } else {
                0
            };
            let to = if line_index == end.0 {
                end.1.min(chars.len())
            } else {
                chars.len()
            };
            if from < to {
                out.extend(&chars[from..to]);
            }
            if line_index < end.0 {
                out.push('\n');
            }
        }
        if out.is_empty() { None } else { Some(out) }
    }

    fn copy_selection(&mut self) -> bool {
        let Some(text) = self.selection_text() else {
            return false;
        };
        self.clipboard_local = text.clone();
        let count = text.chars().count();
        let osc_written = write_osc52(&text);
        let fallback = copy_external(&text);
        let presented = fallback || osc_written && osc52_likely_supported();
        if presented {
            self.set_notice(format!("copied {count} chars"), Tone::Success);
        }
        presented
    }

    fn permission_reply_for_focus(&self) -> PermissionReply {
        match self.permission_focus {
            0 => PermissionReply::Allow,
            1 => PermissionReply::Deny,
            2 => PermissionReply::AllowAlways,
            _ => PermissionReply::DenyAlways,
        }
    }

    fn resolve_permission(&mut self, reply: PermissionReply) {
        self.permission_focus = 0;
        let remember = matches!(
            reply,
            PermissionReply::AllowAlways | PermissionReply::DenyAlways
        );
        if let Some(prompt) = self.permission_prompt.take() {
            if remember && !prompt.one_time {
                match reply {
                    PermissionReply::AllowAlways => {
                        if !self.config.permissions.allow.contains(&prompt.pattern) {
                            self.config.permissions.allow.push(prompt.pattern.clone());
                        }
                    }
                    PermissionReply::DenyAlways => {
                        if !self.config.permissions.deny.contains(&prompt.pattern) {
                            self.config.permissions.deny.push(prompt.pattern.clone());
                        }
                    }
                    PermissionReply::Allow | PermissionReply::Deny => {}
                }
            }
            if let Some(sender) = prompt.reply {
                let reply = if prompt.one_time {
                    match reply {
                        PermissionReply::AllowAlways => PermissionReply::Allow,
                        PermissionReply::DenyAlways => PermissionReply::Deny,
                        other => other,
                    }
                } else {
                    reply
                };
                let _ = sender.send(reply);
            }
        }
    }

    fn cancel_permission(&mut self) {
        crate::tools::cancel_session_terminals(&self.session.id);
        self.resolve_permission(PermissionReply::Deny);
        if let Some(pending) = &self.pending {
            pending.cancel.cancel();
            self.set_notice("Stopping response…", Tone::Info);
        }
    }

    fn accept_trust(&mut self) {
        match self.config_store.trust_and_load(Path::new(&self.cwd)) {
            Ok(config) => self.config = config,
            Err(error) => {
                self.set_notice(clean_text(&error.message), Tone::Error);
                return;
            }
        }
        self.trust_prompt = false;
        self.run_startup_action();
    }

    fn decline_trust(&mut self) {
        self.trust_prompt = false;
        self.quit_requested = true;
    }

    fn run_startup_action(&mut self) {
        let Some(action) = self.startup_action.take() else {
            return;
        };
        match action {
            StartupAction::Chat(prompt) => {
                self.input.set(prompt);
                if let Err(error) = self.send() {
                    self.set_notice(clean_text(&error.message), Tone::Error);
                }
            }
            StartupAction::Council { prompt, budget } => {
                if let Err(error) = self.start_council(prompt, budget, false) {
                    self.set_notice(clean_text(&error.message), Tone::Error);
                }
            }
        }
    }

    fn handle_click(&mut self, action: ClickAction) {
        match action {
            ClickAction::DiffFile(index) => self.select_diff_file(index),
            ClickAction::Toggle(key) => self.toggle_block(key),
            ClickAction::PaletteCommand(command) => {
                let result = if self.page == Page::Council {
                    self.execute_council_command(&command)
                } else {
                    self.run_palette_command(&command)
                };
                if let Err(error) = result {
                    self.set_notice(clean_text(&error.message), Tone::Error);
                }
            }
            ClickAction::Permission(reply) => self.resolve_permission(reply),
            ClickAction::PermissionCancel => self.cancel_permission(),
            ClickAction::CycleMode => {
                if let Err(error) = self.cycle_mode() {
                    self.set_notice(clean_text(&error.message), Tone::Error);
                }
            }
            ClickAction::CycleReasoning => {
                if let Err(error) = self.set_reasoning("") {
                    self.set_notice(clean_text(&error.message), Tone::Error);
                }
            }
            ClickAction::OpenContext | ClickAction::OpenCost => {
                let command = if matches!(action, ClickAction::OpenContext) {
                    "/context"
                } else {
                    "/cost"
                };
                if let Err(error) = self.command_outside_chat_editor(command, "") {
                    self.set_notice(clean_text(&error.message), Tone::Error);
                }
            }
            ClickAction::OpenConnections => {
                if let Err(error) = self.open(Page::Connections) {
                    self.set_notice(clean_text(&error.message), Tone::Error);
                }
            }
            ClickAction::CloseHelp => {
                self.help_open = false;
            }
            ClickAction::TrustAccept => self.accept_trust(),
            ClickAction::TrustDecline => self.decline_trust(),
            ClickAction::ModelChoice(index) => {
                if let Err(error) = self.model_picker_click(index) {
                    self.set_notice(clean_text(&error.message), Tone::Error);
                }
            }
            ClickAction::QueueRemove(index) => {
                if self.editing_queue() {
                    self.set_notice("Finish editing the queue first", Tone::Warning);
                } else if self.queued_messages.remove(index).is_some() {
                    self.set_notice("Removed queued message", Tone::Success);
                }
            }
            ClickAction::QueueEdit(index) => {
                if !self.input.is_empty() {
                    self.set_notice(
                        "Finish or clear your draft before editing the queue",
                        Tone::Warning,
                    );
                } else if let Some(message) = self.queued_messages.get(index) {
                    let edit = format!("/queue replace {} {message}", index + 1);
                    if edit.len() > INPUT_LIMIT {
                        self.set_notice("Message too long for inline edit", Tone::Warning);
                        return;
                    }
                    self.input.set(edit);
                    self.set_notice(
                        "Edit the queued message and press Enter to save",
                        Tone::Info,
                    );
                }
            }
            ClickAction::SessionsArchived => {
                let archived = !self.session_browser.archived;
                if let Err(error) = self.refresh_sessions(archived) {
                    self.set_notice(clean_text(&error.message), Tone::Error);
                }
            }
            ClickAction::SessionArchive => {
                if let Err(error) = self.archive_selected_session() {
                    self.set_notice(clean_text(&error.message), Tone::Error);
                }
            }
            ClickAction::SessionsRefresh => {
                if let Err(error) = self.refresh_sessions(self.session_browser.archived) {
                    self.set_notice(clean_text(&error.message), Tone::Error);
                }
            }
            ClickAction::ToggleSessions => {
                if self.sessions_sidebar {
                    self.sessions_sidebar = false;
                } else {
                    let draft = std::mem::take(&mut self.input);
                    match self.open_sessions() {
                        Ok(()) => {
                            self.page = Page::Chat;
                            self.input = draft;
                            self.sessions_sidebar = true;
                        }
                        Err(error) => {
                            self.input = draft;
                            self.set_notice(clean_text(&error.message), Tone::Error);
                        }
                    }
                }
            }
            ClickAction::SessionSelect(position)
                if self.sessions_sidebar && self.page == Page::Chat =>
            {
                let id = self
                    .session_browser
                    .filtered
                    .get(position)
                    .map(|index| self.session_browser.all[*index].id.clone());
                if let Some(id) = id {
                    let draft = std::mem::take(&mut self.input);
                    match self.resume_session(&id) {
                        Ok(()) => {
                            self.input = draft;
                            self.session_browser.selected = position;
                        }
                        Err(error) => {
                            self.input = draft;
                            self.set_notice(clean_text(&error.message), Tone::Error);
                        }
                    }
                }
            }
            ClickAction::SessionSelect(position) => {
                if self.page == Page::Sessions {
                    if self.session_browser.selected == position {
                        if let Some(meta) = self.session_browser.selected_meta().cloned()
                            && let Err(error) = self.resume_session(&meta.id)
                        {
                            self.set_notice(clean_text(&error.message), Tone::Error);
                        }
                    } else {
                        self.session_select_position(position);
                    }
                }
            }
        }
    }

    fn mouse(&mut self, mouse: MouseInput) {
        let now = Instant::now();
        let shift = mouse.modifiers.contains(KeyModifiers::SHIFT);
        match mouse.kind {
            MouseKind::ScrollUp | MouseKind::ScrollDown => {
                let up = matches!(mouse.kind, MouseKind::ScrollUp);
                if self.trust_prompt
                    || self.memory_editor.is_some()
                    || self.permission_prompt.is_some()
                {
                    return;
                }
                if self.help_open {
                    self.scroll_help(if up { -3 } else { 3 });
                    return;
                }
                if self.model_picker.is_some() {
                    self.model_picker_move(if up { -3 } else { 3 });
                    return;
                }
                let sidebar = self.sidebar_area.get();
                let over_sidebar = self.sessions_sidebar
                    && self.page == Page::Chat
                    && sidebar.contains((mouse.column, mouse.row).into());
                if self.page == Page::Sessions || over_sidebar {
                    self.session_move_selection(if up { -3 } else { 3 });
                    return;
                }
                if matches!(self.page, Page::Chat | Page::Council | Page::ArenaView) {
                    if self.page == Page::Council && self.council_workspace.get() {
                        if up {
                            self.council_output_scroll =
                                self.council_output_scroll.saturating_sub(3);
                        } else {
                            self.council_output_scroll =
                                self.council_output_scroll.saturating_add(3);
                        }
                    } else if up {
                        self.scroll = self.scroll.saturating_add(3);
                    } else {
                        self.scroll = self.scroll.saturating_sub(3);
                    }
                }
            }
            MouseKind::Down(MouseButton::Left) if !shift => {
                self.pending_click = None;
                self.pending_connections_click = None;
                let action = self.click_action_at(mouse.column, mouse.row);
                let allowed_action = if self.trust_prompt {
                    action.filter(|action| {
                        matches!(action, ClickAction::TrustAccept | ClickAction::TrustDecline)
                    })
                } else if self.help_open {
                    action.filter(|a| matches!(a, ClickAction::CloseHelp))
                } else if self.memory_editor.is_some() {
                    None
                } else if self.permission_prompt.is_some() {
                    action.filter(|a| {
                        matches!(
                            a,
                            ClickAction::Permission(_) | ClickAction::PermissionCancel
                        )
                    })
                } else if self.model_picker.is_some() {
                    action.filter(|action| matches!(action, ClickAction::ModelChoice(_)))
                } else {
                    action
                };
                if self.page == Page::Connections
                    && !self.trust_prompt
                    && !self.help_open
                    && self.memory_editor.is_none()
                    && self.permission_prompt.is_none()
                    && self.model_picker.is_none()
                    && allowed_action.is_none()
                {
                    self.pending_connections_click = Some((mouse.column, mouse.row));
                }
                let clickable =
                    allowed_action.is_some() || self.pending_connections_click.is_some();
                let Some((line, col)) = self.mouse_inside(mouse.column, mouse.row) else {
                    self.pending_click = allowed_action;
                    return;
                };
                let count = if clickable {
                    self.last_click = None;
                    1
                } else {
                    let count = match self.last_click {
                        Some((time, last_col, last_row, previous))
                            if now.duration_since(time) < Duration::from_millis(450)
                                && last_col == mouse.column
                                && last_row == mouse.row =>
                        {
                            previous % 3 + 1
                        }
                        _ => 1,
                    };
                    self.last_click = Some((now, mouse.column, mouse.row, count));
                    count
                };
                let line_text = {
                    let view = self.select_view.borrow();
                    view.lines.get(line).cloned().unwrap_or_default()
                };
                let chars: Vec<char> = line_text.chars().collect();
                let col = col.min(chars.len());
                let (anchor, end) = match count {
                    2 => {
                        let mut start = col;
                        while start > 0 && is_word_char(chars[start - 1]) {
                            start -= 1;
                        }
                        let mut finish = col;
                        while finish < chars.len() && is_word_char(chars[finish]) {
                            finish += 1;
                        }
                        ((line, start), (line, finish))
                    }
                    3 => ((line, 0), (line, chars.len())),
                    _ => ((line, col), (line, col)),
                };
                if count == 1 {
                    self.pending_click = allowed_action;
                } else {
                    self.pending_click = None;
                    self.pending_connections_click = None;
                }
                self.selection = Some(Selection {
                    page: self.page,
                    anchor,
                    end,
                });
                self.dragging = count == 1;
            }
            MouseKind::Drag(MouseButton::Left) if !shift => {
                if self.dragging
                    && let Some((line, col)) = self.mouse_clamped(mouse.column, mouse.row)
                    && let Some(selection) = &mut self.selection
                {
                    selection.end = (line, col);
                }
            }
            MouseKind::Up(MouseButton::Left) if !shift => {
                let dragged = self
                    .selection
                    .as_ref()
                    .is_some_and(|selection| selection.anchor != selection.end);
                self.dragging = false;
                if dragged {
                    self.pending_click = None;
                    self.pending_connections_click = None;
                    self.copy_selection();
                } else {
                    self.selection = None;
                    if let Some((column, row)) = self.pending_connections_click.take() {
                        match self.settings.click(column, row, &self.store) {
                            Ok(_) => {}
                            Err(error) => {
                                self.set_notice(clean_text(&error.message), Tone::Error);
                            }
                        }
                    } else if let Some(action) = self.pending_click.take() {
                        self.handle_click(action);
                    }
                }
            }
            _ => {}
        }
    }

    fn reset_history_nav(&mut self) {
        self.history_index = None;
        self.history_draft.clear();
    }

    fn paste(&mut self, text: &str) {
        if self.trust_prompt || self.permission_prompt.is_some() || self.help_open {
            return;
        }
        if let Some(editor) = &mut self.memory_editor {
            editor.insert_str(text, INPUT_LIMIT);
            return;
        }
        if let Some(picker) = &mut self.model_picker {
            let remaining = INPUT_LIMIT.saturating_sub(picker.query.len());
            picker
                .query
                .extend(text.chars().filter(|ch| !ch.is_control()).take(remaining));
            picker.refilter(None);
            return;
        }
        match self.page {
            Page::Connections => self.settings.paste(text),
            Page::Sessions => self.session_append_query(text),
            Page::Chat | Page::Council | Page::ArenaView => {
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
                let editor = if self.page == Page::Chat {
                    &mut self.input
                } else {
                    &mut self.council_input
                };
                if editor.insert_str(&normalized, INPUT_LIMIT) {
                    self.command_index = 0;
                    if self.page == Page::Chat {
                        self.reset_history_nav();
                    }
                }
            }
        }
    }

    fn attach_image(&mut self, path: &std::path::Path) -> bool {
        let Some(path) = path
            .to_str()
            .filter(|path| !path.contains(']') && !path.chars().any(char::is_control))
        else {
            self.set_notice("Image path contains unsupported characters", Tone::Error);
            return false;
        };
        let marker = format!("[image:{path}]");
        if self.input.text().len() + marker.len() > INPUT_LIMIT {
            self.set_notice("Not enough space to attach image", Tone::Warning);
            return false;
        }
        self.paste(&marker);
        self.set_notice("Image attached", Tone::Success);
        true
    }

    async fn key(&mut self, key: KeyEvent) -> bool {
        let control = key.modifiers.contains(KeyModifiers::CONTROL);
        if is_quit_key(key) {
            crate::tools::cancel_session_terminals(&self.session.id);
            if let Some(pending) = &self.pending {
                pending.cancel.cancel();
            }
            if let Some(run) = &self.council_run {
                run.cancel.cancel();
            }
            if self.permission_prompt.is_some() {
                self.resolve_permission(PermissionReply::Deny);
            }
            return true;
        }
        if self.trust_prompt {
            match key.code {
                KeyCode::Char('y' | 'Y') => self.accept_trust(),
                KeyCode::Char('n' | 'N') | KeyCode::Esc => self.decline_trust(),
                KeyCode::Left | KeyCode::Right | KeyCode::Tab | KeyCode::BackTab => {
                    self.trust_focus = (self.trust_focus + 1) % 2;
                }
                KeyCode::Enter => {
                    if self.trust_focus == 0 {
                        self.accept_trust();
                    } else {
                        self.decline_trust();
                    }
                }
                _ => {}
            }
            return self.quit_requested;
        }
        if control && matches!(key.code, KeyCode::Char('v' | 'V')) {
            if self.permission_prompt.is_none() && !self.help_open {
                let chat = matches!(self.page, Page::Chat)
                    && self.model_picker.is_none()
                    && self.memory_editor.is_none();
                if chat && let Some(image) = read_clipboard_image().await {
                    match save_clipboard_image(&image) {
                        Ok(path) => {
                            if !self.attach_image(&path) {
                                let _ = std::fs::remove_file(path);
                            }
                        }
                        Err(_) => self.set_notice("Could not save clipboard image", Tone::Error),
                    }
                } else if let Some(text) = read_clipboard().await {
                    self.paste(&Zeroizing::new(text));
                } else {
                    self.set_notice(
                        "Clipboard unavailable. Try Ctrl+Shift+V or install wl-paste/xclip.",
                        Tone::Warning,
                    );
                }
            }
            return false;
        }
        if control
            && matches!(key.code, KeyCode::Char('g' | 'G'))
            && matches!(self.page, Page::Chat)
            && !self.help_open
            && self.permission_prompt.is_none()
            && self.memory_editor.is_none()
            && self.model_picker.is_none()
        {
            match choose_image().await {
                Ok(Some(path)) => {
                    self.attach_image(&path);
                }
                Ok(None) => {}
                Err(message) => self.set_notice(message, Tone::Warning),
            }
            return false;
        }
        if self.memory_editor.is_some() {
            let control = key.modifiers.contains(KeyModifiers::CONTROL);
            if key.code == KeyCode::Esc {
                self.memory_editor = None;
                return false;
            }
            if key.code == KeyCode::Char('s') && control {
                if let Some(editor) = &self.memory_editor {
                    let path = commands::memory_path(Path::new(&self.cwd));
                    match std::fs::write(&path, editor.text()) {
                        Ok(()) => {
                            self.memory_editor = None;
                            self.set_notice(format!("Saved {}", path.display()), Tone::Success)
                        }
                        Err(error) => {
                            self.set_notice(format!("Cannot save memory: {error}"), Tone::Error)
                        }
                    }
                }
                return false;
            }
            if let Some(editor) = &mut self.memory_editor {
                if key.code == KeyCode::Enter {
                    editor.newline(INPUT_LIMIT);
                } else {
                    editor.apply_key(key, INPUT_LIMIT);
                }
            }
            return false;
        }
        if self.permission_prompt.is_some() {
            let count = if self.permission_prompt.as_ref().is_some_and(|p| p.one_time) {
                2
            } else {
                4
            };
            match (key.code, key.modifiers.contains(KeyModifiers::SHIFT)) {
                (KeyCode::Char('y' | 'Y'), _) => {
                    self.resolve_permission(PermissionReply::Allow);
                }
                (KeyCode::Char('n' | 'N'), _) => {
                    self.resolve_permission(PermissionReply::Deny);
                }
                (KeyCode::Char('a' | 'A'), _) if count == 4 => {
                    self.resolve_permission(PermissionReply::AllowAlways);
                }
                (KeyCode::Char('d' | 'D'), _) if count == 4 => {
                    self.resolve_permission(PermissionReply::DenyAlways);
                }
                (KeyCode::Esc, _) => {
                    self.cancel_permission();
                }
                (KeyCode::Left | KeyCode::BackTab, _) => {
                    self.permission_focus = (self.permission_focus + count - 1) % count;
                }
                (KeyCode::Right | KeyCode::Tab, _) => {
                    self.permission_focus = (self.permission_focus + 1) % count;
                }
                (KeyCode::Enter, _) => {
                    let reply = self.permission_reply_for_focus();
                    self.resolve_permission(reply);
                }
                _ => {}
            }
            return false;
        }
        if self.model_picker.is_some() {
            if let Err(error) = self.model_picker_key(key) {
                self.set_notice(clean_text(&error.message), Tone::Error);
            }
            return self.quit_requested;
        }
        if control
            && key.modifiers.contains(KeyModifiers::SHIFT)
            && matches!(key.code, KeyCode::Char('c' | 'C'))
        {
            self.copy_selection();
            return false;
        }
        if control && key.code == KeyCode::Esc {
            let cancelled = if let Some(run) = &self.council_run {
                if let Ok(slot) = run.phase_cancel.lock()
                    && let Some(phase) = slot.as_ref()
                {
                    phase.cancel();
                    true
                } else {
                    false
                }
            } else {
                false
            };
            if cancelled {
                self.set_notice("Stopping current Council phase…", Tone::Info);
            }
            return false;
        }
        if self.help_open {
            match key.code {
                KeyCode::Esc | KeyCode::Enter | KeyCode::Char('?') => self.help_open = false,
                KeyCode::Up => self.scroll_help(-1),
                KeyCode::Down => self.scroll_help(1),
                KeyCode::PageUp => self.scroll_help(-8),
                KeyCode::PageDown => self.scroll_help(8),
                KeyCode::Home => self.help_scroll = 0,
                KeyCode::End => self.help_scroll = self.help_max_scroll.get(),
                _ => {}
            }
            return false;
        }
        let result = match key.code {
            KeyCode::F(1) => self.open(Page::Chat),
            KeyCode::F(2) => self.open(Page::Connections),
            #[cfg(feature = "council")]
            KeyCode::F(3) => self.open(Page::Council),
            _ => match self.page {
                Page::Connections => match self
                    .settings
                    .key(key, &self.store, &self.config_store)
                    .await
                {
                    Ok(true) => self.open(Page::Chat),
                    Ok(false) => Ok(()),
                    Err(error) => Err(error),
                },
                Page::Chat => self.chat_key(key),
                Page::Sessions => self.sessions_key(key),
                Page::Council | Page::ArenaView => self.council_key(key),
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
        if self.page != page {
            self.selection = None;
            self.dragging = false;
        }
        self.page = page;
        if page == Page::Chat && self.pending.is_none() {
            self.sync_profile()?;
        }
        Ok(())
    }

    fn cycle_mode(&mut self) -> Result<()> {
        if self.config_store.access.read_only() {
            self.set_notice("Plan mode is locked by --sandbox read-only", Tone::Info);
            return Ok(());
        }
        self.mode = self.mode.next();
        self.clear_notice();
        Ok(())
    }

    fn reset_session(&mut self) -> Result<()> {
        self.ensure_session_switch_allowed()?;
        let id = new_session_id();
        let connection_id = self
            .profile
            .as_ref()
            .map_or_else(String::new, |profile| profile.id.as_str().to_owned());
        let model = self
            .profile
            .as_ref()
            .and_then(|profile| profile.model_ids.first())
            .cloned()
            .unwrap_or_default();
        let session =
            Arc::new(
                self.session_store
                    .create(&id, &self.cwd, &connection_id, &model)?,
            );
        self.session = session;
        self.session_state = SessionState::new(id);
        self.history.clear();
        self.input_history.clear();
        self.reset_history_nav();
        self.turn = 0;
        self.expanded.borrow_mut().clear();
        self.council_view = CouncilView::default();
        self.council_output_scroll = 0;
        self.council_workspace.set(false);
        self.council_input.clear();
        self.command_index = 0;
        self.selection = None;
        self.dragging = false;
        self.pending_click = None;
        self.scroll = 0;
        if let Ok(mut todos) = self.todos.lock() {
            todos.clear();
        }
        if let Ok(mut budget) = self.budget.lock() {
            *budget = Budget::empty();
        }
        Ok(())
    }

    fn sync_profile(&mut self) -> Result<()> {
        let selected = match self.store.selected_connection()? {
            Some(id) => self.store.get(&id)?,
            None => None,
        };
        self.profile = selected;
        Ok(())
    }

    fn chat_palette(&self) -> Vec<(String, String)> {
        let prefix = self.input.text();
        let skill_prefix = prefix
            .strip_prefix("/skill ")
            .map(str::trim_start)
            .filter(|name| !name.contains(char::is_whitespace));
        if skill_prefix.is_none() {
            self.skill_choices.borrow_mut().take();
            if !prefix.starts_with('/') || prefix.contains(char::is_whitespace) {
                return Vec::new();
            }
        }
        let home = std::env::var_os("HOME")
            .map(std::path::PathBuf::from)
            .unwrap_or_default();
        if let Some(name) = skill_prefix {
            // Discover once per open picker, not on every terminal redraw.
            return self
                .skill_choices
                .borrow_mut()
                .get_or_insert_with(|| crate::skills::discover(Path::new(&self.cwd), &home))
                .iter()
                .filter(|skill| skill.name.starts_with(name))
                .map(|skill| (format!("/skill {}", skill.name), skill.description.clone()))
                .collect();
        }
        let mut matches: Vec<_> = chat_palette_matches(prefix)
            .into_iter()
            .map(|(name, description)| (name.to_owned(), description.to_owned()))
            .collect();
        if "/skill".starts_with(prefix) {
            let index = matches
                .iter()
                .position(|(name, _)| name == "/skills")
                .unwrap_or(matches.len());
            matches.insert(index, ("/skill".into(), "Choose a skill".into()));
        }
        matches.extend(
            commands::custom_command_names(Path::new(&self.cwd), &home)
                .into_iter()
                .filter(|name| name.starts_with(prefix))
                .map(|name| (name, "Custom prompt".to_owned())),
        );
        matches
    }

    fn fill_palette_command(&mut self, command: String) {
        let suffix = if command == "/skill" || command.starts_with("/skill ") {
            " "
        } else {
            ""
        };
        self.input.set(command + suffix);
        self.command_index = 0;
    }

    fn run_palette_command(&mut self, command: &str) -> Result<()> {
        if command == "/skill" || command.starts_with("/skill ") {
            self.fill_palette_command(command.to_owned());
            return Ok(());
        }
        let home = std::env::var_os("HOME")
            .map(std::path::PathBuf::from)
            .unwrap_or_default();
        if let Some(prompt) = commands::custom_prompt(Path::new(&self.cwd), &home, command)? {
            self.input.set(prompt);
            self.send()
        } else {
            self.execute_chat_command(command)
        }
    }

    fn selected_palette_command(&self) -> Option<String> {
        let matches = self.chat_palette();
        if matches.is_empty() {
            return None;
        }
        let index = self.command_index.min(matches.len() - 1);
        Some(matches[index].0.clone())
    }

    fn council_palette(&self) -> Vec<(&'static str, &'static str)> {
        let text = self.council_input.text();
        if !text.starts_with('/') || text.chars().any(char::is_whitespace) {
            return Vec::new();
        }
        commands::palette_matches_for_context(text, true)
    }

    fn selected_council_palette_command(&self) -> Option<&'static str> {
        let matches = self.council_palette();
        if matches.is_empty() {
            return None;
        }
        let index = self.command_index.min(matches.len() - 1);
        Some(matches[index].0)
    }

    fn exact_chat_command(text: &str) -> Option<&'static str> {
        commands::canonical(text.trim())
    }

    fn output(&mut self, text: impl Into<String>) {
        let text = clean_text(&text.into());
        let text = text.trim_end_matches('\n').to_owned();
        if text.is_empty() {
            return;
        }
        if self.session_state.transcript.last().is_some_and(|entry| {
            entry.turn == self.turn
                && matches!(&entry.kind,TranscriptKind::Notice(previous) if previous==&text)
        }) {
            return;
        }
        self.session_state.transcript.push(TranscriptEntry {
            turn: self.turn,
            kind: TranscriptKind::Notice(text),
        });
    }

    fn snapshot_for_turn(&mut self, turn: u64) {
        let warning = match self.session.snapshot_workspace(Path::new(&self.cwd), turn) {
            Ok(false) => return,
            Ok(true) => {
                "Workspace snapshot is incomplete; rewind may not restore every file".to_owned()
            }
            Err(error) => format!(
                "Workspace snapshot failed; rewind cannot restore this turn: {}",
                error.message
            ),
        };
        self.output(&warning);
        self.set_notice(warning, Tone::Warning);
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

    fn council_palette_step(&mut self, delta: isize) -> bool {
        let len = self.council_palette().len();
        if len == 0 {
            return false;
        }
        self.command_index =
            ((self.command_index as isize + delta).rem_euclid(len as isize)) as usize;
        true
    }

    fn execute_chat_command(&mut self, command: &str) -> Result<()> {
        self.execute_chat_command_args(command, "")
    }

    fn current_main_model(&self) -> Option<ModelRef> {
        self.profile.as_ref().and_then(|profile| {
            profile.model_ids.first().map(|model_id| ModelRef {
                connection_id: profile.id.clone(),
                model_id: model_id.clone(),
            })
        })
    }

    fn reasoning_label(&self) -> String {
        let selected = self.config.reasoning_effort;
        let effective = self
            .profile
            .as_ref()
            .and_then(|profile| {
                profile.model_ids.first().map(|model| {
                    accordcode_gateway::effective_reasoning_effort(profile, model, selected)
                })
            })
            .unwrap_or(ReasoningEffort::Auto);
        if selected != ReasoningEffort::Auto && effective == ReasoningEffort::Auto {
            return "auto (fallback)".to_owned();
        }
        match effective {
            ReasoningEffort::Auto => "auto",
            ReasoningEffort::Low => "low",
            ReasoningEffort::Medium => "medium",
            ReasoningEffort::High => "high",
            ReasoningEffort::Xhigh => "xhigh",
            ReasoningEffort::Max => "max",
        }
        .to_owned()
    }

    fn set_reasoning(&mut self, args: &str) -> Result<()> {
        let level = match args.trim().to_ascii_lowercase().as_str() {
            "" => match self.config.reasoning_effort {
                ReasoningEffort::Auto => ReasoningEffort::Low,
                ReasoningEffort::Low => ReasoningEffort::Medium,
                ReasoningEffort::Medium => ReasoningEffort::High,
                ReasoningEffort::High | ReasoningEffort::Xhigh | ReasoningEffort::Max => {
                    ReasoningEffort::Auto
                }
            },
            "auto" => ReasoningEffort::Auto,
            "low" => ReasoningEffort::Low,
            "medium" => ReasoningEffort::Medium,
            "high" => ReasoningEffort::High,
            "xhigh" => ReasoningEffort::Xhigh,
            "max" => ReasoningEffort::Max,
            _ => {
                return Err(AccordError::invalid(
                    "Use /reasoning auto|low|medium|high|xhigh|max",
                ));
            }
        };
        let previous = self.config.reasoning_effort;
        self.config.reasoning_effort = level;
        if let Err(error) = self.config_store.save(&self.config) {
            self.config.reasoning_effort = previous;
            return Err(error);
        }
        self.set_notice(format!("Reasoning: {}", self.reasoning_label()), Tone::Info);
        Ok(())
    }

    fn command_outside_chat_editor(&mut self, command: &str, args: &str) -> Result<()> {
        // Shared commands consume the chat editor. Isolate it unless the
        // command deliberately switched or cleared the session.
        let session = self.session.id.clone();
        let draft = std::mem::take(&mut self.input);
        let index = self.history_index.take();
        let saved = std::mem::take(&mut self.history_draft);
        let result = self.execute_chat_command_args(command, args);
        if self.session.id == session {
            self.input = draft;
            self.history_index = index;
            self.history_draft = saved;
        }
        result
    }

    fn execute_chat_command_args(&mut self, command: &str, args: &str) -> Result<()> {
        if command == "/models" && args.trim() == "refresh" {
            self.input.clear();
            self.command_index = 0;
            self.reset_history_nav();
            return self.command_model("refresh");
        }
        let canonical = commands::canonical(command);
        let Some(name) = canonical else {
            return Err(AccordError::invalid(format!(
                "Unknown command: {command}. Use /help."
            )));
        };
        if self.compact_rx.is_some()
            && matches!(
                name,
                "/compact"
                    | "/clear"
                    | "/resume"
                    | "/rewind"
                    | "/sessions"
                    | "/model"
                    | "/connections"
                    | "/todo"
            )
        {
            return Err(AccordError::invalid(
                "Wait for history compaction before changing this session.",
            ));
        }
        if name != "/queue" {
            self.input.clear();
            self.command_index = 0;
            self.reset_history_nav();
        }
        match name {
            "/copy" => {
                let text = self
                    .session_state
                    .latest_assistant_text()
                    .ok_or_else(|| AccordError::invalid("No assistant reply to copy."))?
                    .to_owned();
                self.clipboard_local = text.clone();
                let osc = write_osc52(&text);
                if copy_external(&text) || (osc && osc52_likely_supported()) {
                    self.set_notice("Copied assistant reply", Tone::Success);
                } else {
                    return Err(AccordError::invalid(
                        "Could not access clipboard; check terminal clipboard support or install wl-copy/xclip.",
                    ));
                }
            }
            "/session" => {
                let args = args.trim();
                if let Some(title) = args.strip_prefix("rename ") {
                    let title = title.trim();
                    if title.is_empty()
                        || title.chars().count() > 120
                        || title.chars().any(char::is_control)
                    {
                        return Err(AccordError::invalid(
                            "Session name must contain 1–120 printable characters",
                        ));
                    }
                    self.session_store.update_preferences(
                        &self.session.id,
                        Some(Some(title.to_owned())),
                        None,
                    )?;
                    self.set_notice("Session renamed", Tone::Success);
                } else if args == "pin" || args == "unpin" {
                    self.session_store.update_preferences(
                        &self.session.id,
                        None,
                        Some(args == "pin"),
                    )?;
                    self.set_notice(
                        if args == "pin" {
                            "Session pinned"
                        } else {
                            "Session unpinned"
                        },
                        Tone::Success,
                    );
                } else if args == "rename-reset" {
                    self.session_store
                        .update_preferences(&self.session.id, Some(None), None)?;
                    self.set_notice("Session name reset", Tone::Success);
                } else {
                    return Err(AccordError::invalid(
                        "Use /session rename <name>, /session rename-reset, /session pin or /session unpin",
                    ));
                }
            }
            "/queue" => {
                let (action, rest) = args
                    .trim()
                    .split_once(char::is_whitespace)
                    .unwrap_or((args.trim(), ""));
                let (number, text) = rest
                    .trim_start()
                    .split_once(char::is_whitespace)
                    .unwrap_or((rest.trim(), ""));
                let index = number
                    .parse::<usize>()
                    .ok()
                    .and_then(|n| n.checked_sub(1))
                    .filter(|&n| n < self.queued_messages.len())
                    .ok_or_else(|| {
                        AccordError::invalid("Use /queue remove N or /queue replace N text")
                    })?;
                match action {
                    "remove" if text.trim().is_empty() => {
                        self.queued_messages.remove(index);
                    }
                    "replace" => {
                        let text = text.trim_start();
                        if text.is_empty() {
                            return Err(AccordError::invalid("Use /queue replace N text"));
                        }
                        self.queued_messages[index] = text.to_owned();
                    }
                    _ => {
                        return Err(AccordError::invalid(
                            "Use /queue remove N or /queue replace N text",
                        ));
                    }
                }
                self.input.clear();
                self.command_index = 0;
                self.reset_history_nav();
                self.set_notice("Queue updated", Tone::Success);
            }
            "/help" => {
                self.input.clear();
                self.command_index = 0;
                self.reset_history_nav();
                self.clear_notice();
                self.help_open = true;
                self.help_scroll = 0;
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
            "/exit" => {
                self.quit_requested = true;
            }
            "/init" => {
                let path = commands::init_memory(Path::new(&self.cwd))?;
                self.output(format!("Created project memory at {}", path.display()));
                self.set_notice("Project memory created", Tone::Success);
            }
            "/memory" => {
                let path = commands::memory_path(Path::new(&self.cwd));
                let trimmed = args.trim();
                if trimmed.is_empty() {
                    let content = read_memory(&path)?;
                    let mut editor = Editor::new();
                    editor.set(content);
                    self.memory_editor = Some(editor);
                } else if trimmed == "show" {
                    let content = std::fs::read_to_string(&path).map_err(|_| {
                        let name = path.file_name().map_or_else(
                            || "AGENTS.md".to_owned(),
                            |name| name.to_string_lossy().into_owned(),
                        );
                        AccordError::invalid(format!("No {name} yet; run /init"))
                    })?;
                    self.output(content);
                } else if let Some(extra) = trimmed.strip_prefix("append ") {
                    let mut existing = read_memory(&path)?;
                    if !existing.ends_with('\n') && !existing.is_empty() {
                        existing.push('\n');
                    }
                    existing.push_str(extra);
                    existing.push('\n');
                    std::fs::write(&path, existing).map_err(|error| {
                        AccordError::invalid(format!("Cannot write memory: {error}"))
                    })?;
                    self.set_notice("Project memory updated", Tone::Success);
                } else {
                    return Err(AccordError::invalid(
                        "Usage: /memory [show | append <text>] (no args opens the editor)",
                    ));
                }
            }
            "/review" | "/agent" => {
                self.input.set(format!("{command} {args}"));
                return self.send();
            }
            "/plan" => {
                if self.config_store.access.read_only() {
                    return Err(AccordError::invalid(
                        "Plan mode is locked by --sandbox read-only",
                    ));
                }
                if self.mode == AccessMode::Plan {
                    self.mode = AccessMode::Write;
                    self.output("Plan mode off — Confirm edits");
                    self.set_notice("Confirm edits", Tone::Info);
                } else {
                    let previous = self.mode;
                    self.mode = AccessMode::Plan;
                    self.output(format!(
                        "Plan mode on (read-only planning); previous mode: {}",
                        previous.label()
                    ));
                    self.set_notice("plan mode on", Tone::Info);
                }
            }
            "/arena" | "/council" => {
                if name == "/council" && args.trim().is_empty() {
                    self.input.clear();
                    self.reset_history_nav();
                    self.open(Page::Council)?;
                } else {
                    let (task, budget, no_review) = parse_arena_args(args)?;
                    self.input.clear();
                    self.reset_history_nav();
                    self.open(Page::Council)?;
                    self.start_council(task, budget, no_review)?;
                }
            }
            "/arena-view" => {
                self.input.clear();
                self.reset_history_nav();
                if args.trim() == "off" {
                    self.open(Page::Council)?;
                } else {
                    self.open(Page::ArenaView)?;
                }
            }
            "/roles" => {
                let main_model = self.current_main_model();
                let output = commands::handle_roles(&mut self.config, args, main_model.as_ref())?;
                if !args.trim().is_empty() && args.trim() != "list" {
                    self.config_store.save(&self.config)?;
                }
                self.output(output);
            }
            "/diff" => {
                let arg = args.trim();
                if arg.is_empty() {
                    self.diff_panel = !self.diff_panel;
                } else {
                    self.diff_panel = true;
                }
                if self.diff_panel {
                    self.diff_files = commands::git_changed_files(Path::new(&self.cwd));
                    self.diff_selected = 0;
                    self.diff_selected_path = if arg.is_empty() || arg == "refresh" {
                        None
                    } else {
                        Some(arg.to_owned())
                    };
                    self.diff_text = if arg.is_empty() || arg == "refresh" {
                        commands::git_diff(Path::new(&self.cwd))
                    } else {
                        commands::git_diff_file(Path::new(&self.cwd), arg)
                    };
                    self.set_notice(
                        "Diff: /diff refresh · /diff <path> · /diff to close",
                        Tone::Info,
                    );
                } else {
                    self.set_notice("Diff panel hidden", Tone::Info);
                }
            }
            "/permissions" => {
                let output =
                    commands::handle_permissions(&mut self.config, &self.config_store, args)?;
                if !args.trim().is_empty() {
                    self.config_store.save(&self.config)?;
                }
                self.output(output);
            }
            "/skills" => {
                self.output(commands::list_skills(Path::new(&self.cwd), args)?);
            }
            "/plugins" => {
                if self.plugins_rx.is_some() {
                    return Err(AccordError::invalid(
                        "A plugin operation is already in progress",
                    ));
                }
                let (tx, rx) = oneshot::channel();
                let cwd = Path::new(&self.cwd).to_owned();
                let args = args.to_owned();
                self.plugins_rx = Some(rx);
                tokio::spawn(async move {
                    let _ = tx.send(commands::handle_plugins(&cwd, &args).await);
                });
                self.set_notice("Checking plugins…", Tone::Info);
            }
            "/model" => {
                self.command_model(args)?;
            }
            "/reasoning" => self.set_reasoning(args)?,
            "/agents" => {
                let mut lines = Vec::new();
                lines.push("Background sessions:".to_owned());
                if self.pending.is_some() {
                    lines.push("  chat response streaming".to_owned());
                }
                if self.compact_rx.is_some() {
                    lines.push("  compaction job".to_owned());
                }
                if self.doctor_rx.is_some() {
                    lines.push("  doctor network check".to_owned());
                }
                if self.plugins_rx.is_some() {
                    lines.push("  plugin operation".to_owned());
                }
                if self.pending.is_none()
                    && self.council_run.is_none()
                    && self.compact_rx.is_none()
                    && self.doctor_rx.is_none()
                    && self.plugins_rx.is_none()
                {
                    lines.push("  (no running background jobs)".to_owned());
                }
                self.output(lines.join("\n"));
            }
            "/todo" => {
                let mut todos = self.todos.lock().unwrap().clone();
                let output = commands::handle_todo(&mut todos, args)?;
                *self.todos.lock().unwrap() = todos.clone();
                let _ = self.session.append(&SessionEvent::Todo {
                    turn: self.turn,
                    todos: todos.clone(),
                });
                self.session_state.apply(&SessionEvent::Todo {
                    turn: self.turn,
                    todos,
                });
                self.output(output);
            }
            "/search" => {
                let output = commands::search_project(Path::new(&self.cwd), args)?;
                self.output(output);
            }
            "/context" => {
                let profile = self
                    .store
                    .selected_connection()
                    .ok()
                    .flatten()
                    .and_then(|id| self.store.get(&id).ok().flatten());
                let metric = profile.as_ref().and_then(|profile| {
                    profile.model_ids.first().and_then(|model| {
                        self.session_state
                            .reported_context_metric(profile.id.as_str(), model)
                    })
                });
                let (window, known) = self.context_window();
                let mut text = match metric
                    .and_then(|m| Some((m, m.exact_input_tokens()?, m.exact_output_tokens()?)))
                {
                    Some((metric, input, output)) => {
                        let total = input.saturating_add(output);
                        let limit = if known {
                            format!(" / {window} ({:.1}%)", total as f64 / window as f64 * 100.0)
                        } else {
                            " · model limit unavailable".to_owned()
                        };
                        let mut usage = format!(
                            "Last provider request: {total}{limit} tokens\nUsage: input {input} · output {output}"
                        );
                        if metric.cached_input_tokens > 0 {
                            usage
                                .push_str(&format!(" · cache read {}", metric.cached_input_tokens));
                        }
                        if metric.cache_write_tokens > 0 {
                            usage
                                .push_str(&format!(" · cache write {}", metric.cache_write_tokens));
                        }
                        if metric.cached_input_tokens > 0 || metric.cache_write_tokens > 0 {
                            usage.push_str(" (cache included in input)");
                        }
                        if let Some(tokens) = metric.reasoning_tokens {
                            usage.push_str(&format!("\nreasoning {tokens} (included in output)"));
                        }
                        usage.push_str(&format!(
                            "\nProvider reported · {} · calculated request cost {}",
                            metric.tps_text(),
                            metric.calculated_cost().map_or_else(
                                || "unavailable".into(),
                                crate::pricing::format_calculated_usd
                            )
                        ));
                        usage
                    }
                    None => "Context: unavailable — provider usage not reported for this request."
                        .to_owned(),
                };
                if !known {
                    text.push_str(
                        "\nModel context limit: unavailable (configured budget kept internal)",
                    );
                }
                text.push_str("\nNext request may differ. Provider does not report exact per-category usage for system instructions, tools, images, or conversation.");
                self.output(text);
            }
            "/compact" => {
                if self.pending.is_some() || self.council_run.is_some() || self.compact_rx.is_some()
                {
                    return Err(AccordError::invalid(
                        "Stop the current response or wait for active compaction before compacting.",
                    ));
                }
                self.sync_profile()?;
                let Some(profile) = self.profile.clone() else {
                    return Err(AccordError::invalid(
                        "Select a connection before compacting.",
                    ));
                };
                let Some(model_id) = profile.model_ids.first().cloned() else {
                    return Err(AccordError::invalid(
                        "The selected connection has no models",
                    ));
                };
                let messages = self.session_state.history.clone();
                if messages.is_empty() {
                    self.output("History is empty; nothing to compact.");
                    return Ok(());
                }
                let transport = Arc::clone(&self.transport);
                let todos = Arc::clone(&self.todos);
                let model = ModelRef {
                    connection_id: profile.id.clone(),
                    model_id,
                };
                let (sender, receiver) = mpsc::unbounded_channel();
                self.compact_rx = Some(receiver);
                tokio::spawn(async move {
                    let result = agent::compact_messages(
                        &transport,
                        &model,
                        &messages,
                        &todos,
                        (),
                        Cancellation::default(),
                    )
                    .await
                    .map(|(summary, kept)| {
                        let compacted = messages.len().saturating_sub(kept.len());
                        (summary, kept, compacted)
                    });
                    let _ = sender.send(result);
                });
                self.set_notice("Compacting conversation history…", Tone::Info);
            }
            "/cost" => {
                let metrics = &self.session_state.metrics;
                let measured: Vec<_> = metrics
                    .iter()
                    .filter(|m| {
                        m.exact_input_tokens().is_some() && m.exact_output_tokens().is_some()
                    })
                    .collect();
                let complete = measured.len() == metrics.len() && !metrics.is_empty();
                let input = measured
                    .iter()
                    .filter_map(|m| m.exact_input_tokens())
                    .fold(0, u64::saturating_add);
                let output = measured
                    .iter()
                    .filter_map(|m| m.exact_output_tokens())
                    .fold(0, u64::saturating_add);
                let cost = calculated_total(metrics).map_or_else(
                    || "unavailable".into(),
                    crate::pricing::format_calculated_usd,
                );
                let mut text = format!("Calculated session cost: {cost}\n");
                if !measured.is_empty() {
                    text.push_str(&format!(
                        "Provider reported: {} requests · in {input} · out {output} tokens{}\n",
                        measured.len(),
                        if complete { "" } else { " (partial subtotal)" }
                    ));
                }
                if !complete {
                    text.push_str(&format!(
                        "Token usage unavailable for {} requests\n",
                        metrics.len() - measured.len()
                    ));
                }
                let mut counts = measured
                    .iter()
                    .filter_map(|m| m.reasoning_tokens)
                    .peekable();
                if counts.peek().is_some() {
                    let reported = counts.clone().count();
                    let tokens = counts.fold(0u64, u64::saturating_add);
                    text.push_str(&format!("Reasoning: {tokens} (included in output; reported for {reported}/{} requests)\n",metrics.len()));
                }
                let cache_read = measured
                    .iter()
                    .map(|m| m.cached_input_tokens)
                    .fold(0, u64::saturating_add);
                let cache_write = measured
                    .iter()
                    .map(|m| m.cache_write_tokens)
                    .fold(0, u64::saturating_add);
                if cache_read > 0 || cache_write > 0 {
                    text.push_str(&format!(
                        "Reported cache tokens: read {cache_read} · write {cache_write}\n"
                    ));
                }
                let mut by_model: std::collections::BTreeMap<&str, Vec<&ResponseMetrics>> =
                    Default::default();
                let mut by_role: std::collections::BTreeMap<&str, Vec<&ResponseMetrics>> =
                    Default::default();
                for m in metrics {
                    by_model.entry(&m.model).or_default().push(m);
                    by_role.entry(&m.role).or_default().push(m);
                }
                for (title, groups) in [("By model", by_model), ("By role", by_role)] {
                    text.push_str(&format!("{title}:\n"));
                    for (name, group) in groups {
                        let total = group.iter().try_fold((0u64, 0u64), |(i, o), m| {
                            Some((
                                i.saturating_add(m.exact_input_tokens()?),
                                o.saturating_add(m.exact_output_tokens()?),
                            ))
                        });
                        let usage = total.map_or_else(
                            || "token usage unavailable".to_owned(),
                            |(i, o)| format!("in {i} · out {o}"),
                        );
                        text.push_str(&format!("  {} · {usage}\n", clean_text(name)));
                    }
                }
                if !metrics.is_empty() {
                    text.push_str("Requests (latest 10, costs calculated from rates):\n");
                    for (index, m) in metrics.iter().enumerate().rev().take(10) {
                        let exact = m.exact_input_tokens().zip(m.exact_output_tokens());
                        let usage = exact.map_or_else(
                            || "token usage unavailable".into(),
                            |(i, o)| format!("in {i} · out {o} tokens"),
                        );
                        let local = if m.measurements_v1 {
                            match (m.local_input_bytes, m.local_output_chars) {
                                (Some(bytes), Some(chars)) => {
                                    format!(" · local input {bytes} bytes · output {chars} chars")
                                }
                                (Some(bytes), None) => format!(" · local input {bytes} bytes"),
                                (None, Some(chars)) => format!(" · local output {chars} chars"),
                                _ => String::new(),
                            }
                        } else {
                            String::new()
                        };
                        let price = m.calculated_cost().map_or_else(
                            || "unavailable".into(),
                            crate::pricing::format_calculated_usd,
                        );
                        text.push_str(&format!(
                            "  #{} {} · {usage}{local} · {} · calculated cost {price}\n",
                            index + 1,
                            clean_text(&m.model),
                            m.tps_text()
                        ));
                    }
                } else {
                    text.push_str("  (no model requests recorded yet)");
                }
                self.output(text.trim_end().to_owned());
            }
            "/sessions" if !args.trim().is_empty() => {
                let message =
                    commands::session_archive(&self.session_store, &self.session.id, args)?;
                self.sessions_sidebar = false;
                self.output(message);
            }
            "/sessions" => {
                self.open_sessions()?;
            }
            "/resume" => {
                let id = args.trim();
                if id.is_empty() {
                    self.open_sessions()?;
                } else {
                    self.resume_session(id)?;
                }
            }
            "/rewind" => {
                self.command_rewind(args)?;
            }
            "/fork" => {
                let new_id = self.session_store.fork(&self.session.id)?;
                self.output(format!(
                    "Forked session {new_id} (current {} unchanged). Resume the fork in a new process: accordcode --resume {new_id}",
                    self.session.id
                ));
                self.set_notice(format!("Forked session {new_id}"), Tone::Success);
            }
            "/export" => {
                let markdown = self.session_store.export_markdown(&self.session_state);
                let target = if args.trim().is_empty() {
                    Path::new(&self.cwd).join(format!("accordcode-{}.md", self.session.id))
                } else {
                    Path::new(args.trim()).to_path_buf()
                };
                SessionStore::write_export(&target, &markdown)?;
                self.output(format!("Exported session to {}", target.display()));
                self.set_notice("Session exported", Tone::Success);
            }
            "/clear" => {
                self.reset_session()?;
                self.output(format!("Started new session {}", self.session.id));
                self.set_notice("Context cleared; new session started.", Tone::Success);
            }
            "/hooks" => {
                let output = commands::handle_hooks(&mut self.config, args)?;
                if !args.trim().is_empty() {
                    self.config_store.save(&self.config)?;
                }
                self.output(output);
            }
            "/config" => {
                let output = commands::format_config(&self.store, &self.config);
                self.output(output);
            }
            "/status" => {
                let mut lines = vec![
                    format!("AccordCode v{}", env!("CARGO_PKG_VERSION")),
                    format!("Session: {}", self.session.id),
                    format!("Directory: {}", self.cwd),
                    format!("Mode: {}", self.mode.label()),
                ];
                lines.extend(commands::tool_limits(&self.config_store, &self.config));
                match &self.profile {
                    Some(profile) => lines.push(format!(
                        "Provider: {} ({}) · protocol {:?} · profile {}",
                        profile.name,
                        profile.id.as_str(),
                        profile.protocol,
                        profile_name(profile.client_profile)
                    )),
                    None => lines.push("Provider: none selected".to_owned()),
                }
                if let Some(profile) = &self.profile {
                    lines.push(format!(
                        "Model: {}",
                        profile.model_ids.first().map_or("(none)", String::as_str)
                    ));
                }
                let requests = self.session_state.metrics.len();
                let usage = self.session_state.metrics.iter().try_fold(0u64, |sum, m| {
                    Some(
                        sum.saturating_add(m.exact_input_tokens()?)
                            .saturating_add(m.exact_output_tokens()?),
                    )
                });
                let usage = usage
                    .filter(|_| !self.session_state.metrics.is_empty())
                    .map_or_else(
                        || "token usage unavailable".into(),
                        |n| format!("{n} tokens (provider reported)"),
                    );
                let cost = calculated_total(&self.session_state.metrics).map_or_else(
                    || "unavailable".into(),
                    crate::pricing::format_calculated_usd,
                );
                lines.push(format!(
                    "Calculated session cost: {cost} · {} requests · {usage}",
                    requests
                ));
                let profile = self
                    .store
                    .selected_connection()
                    .ok()
                    .flatten()
                    .and_then(|id| self.store.get(&id).ok().flatten());
                let usage = profile.as_ref().and_then(|profile| {
                    profile.model_ids.first().and_then(|model| {
                        self.session_state
                            .reported_context_usage(profile.id.as_str(), model)
                    })
                });
                let (window, known) = self.context_window();
                lines.push(match usage {
                    Some(tokens) if known => format!(
                        "Context: {tokens} / {window} tokens ({:.1}%)",
                        tokens as f64 / window as f64 * 100.0
                    ),
                    Some(tokens) => format!("Context: {tokens} tokens · model limit unavailable"),
                    None => "Context: unavailable".to_owned(),
                });
                let mut warnings = Vec::new();
                if self.store.cleanup_pending().unwrap_or(true) {
                    warnings.push("secret cleanup pending (connections retry-cleanup)".to_owned());
                }
                if self.profile.is_none() {
                    warnings.push("no active connection".to_owned());
                }
                if !self.config.permissions.deny.is_empty() {
                    warnings.push(format!(
                        "{} deny permission rule(s)",
                        self.config.permissions.deny.len()
                    ));
                }
                if warnings.is_empty() {
                    lines.push("Warnings: none".to_owned());
                } else {
                    lines.push(format!("Warnings: {}", warnings.join("; ")));
                }
                self.output(lines.join("\n"));
            }
            "/doctor" => {
                self.command_doctor()?;
            }
            _ => {
                self.output(format!("not implemented yet: {name}"));
            }
        }
        Ok(())
    }

    fn command_model(&mut self, args: &str) -> Result<()> {
        let trimmed = args.trim();
        if trimmed == "refresh" || trimmed == "models refresh" {
            self.sync_profile()?;
            let Some(profile) = self.profile.clone() else {
                return Err(AccordError::invalid("Select a connection first"));
            };
            let store = Arc::clone(&self.store);
            let config_store = Arc::clone(&self.config_store);
            let id = profile.id.clone();
            let sender = self.refresh_tx.clone();
            self.output("Refreshing model list…");
            tokio::spawn(async move {
                let result = crate::models::refresh_connection(&store, &id, Some(&config_store))
                    .await
                    .map(|fetch| {
                        format!("{}: {} models refreshed", id.as_str(), fetch.models.len())
                    });
                if let Some(sender) = sender {
                    let _ = sender.send(result);
                }
            });
            return Ok(());
        }
        #[cfg(feature = "council")]
        if let Some(rest) = trimmed.strip_prefix("role ") {
            let main_model = self.current_main_model();
            let output = commands::handle_roles(
                &mut self.config,
                &format!("set {rest}"),
                main_model.as_ref(),
            )?;
            self.config_store.save(&self.config)?;
            self.output(output);
            return Ok(());
        }
        if trimmed.is_empty() {
            return self.open_model_picker();
        }
        self.sync_profile()?;
        let Some(profile) = self.profile.clone() else {
            return Err(AccordError::invalid("Select a connection first"));
        };
        let entries = crate::models::cache_models(&profile);
        let chosen = if let Ok(index) = trimmed.parse::<usize>() {
            entries
                .get(index.saturating_sub(1))
                .map(|model| model.id.clone())
        } else {
            entries
                .iter()
                .find(|model| model.id == trimmed)
                .map(|model| model.id.clone())
        }
        .ok_or_else(|| AccordError::invalid(format!("Unknown model: {trimmed}")))?;
        let mut updated = profile.clone();
        updated.model_ids.retain(|model| model != &chosen);
        updated.model_ids.insert(0, chosen.clone());
        self.store.save(&updated, None)?;
        self.sync_profile()?;
        self.output(format!("Main session model set to {chosen}"));
        self.set_notice(format!("Model: {chosen}"), Tone::Success);
        Ok(())
    }

    fn open_model_picker(&mut self) -> Result<()> {
        if self.pending.is_some() || self.council_run.is_some() {
            return Err(AccordError::invalid(
                "Stop the current response before changing the model.",
            ));
        }
        self.sync_profile()?;
        let profiles = self.store.list()?;
        if profiles.is_empty() {
            return Err(AccordError::invalid("Select a connection first"));
        }
        let mut choices = Vec::new();
        for profile in &profiles {
            for model in crate::models::cache_models(profile) {
                choices.push(ModelChoice {
                    connection_id: profile.id.clone(),
                    connection_name: profile.name.clone(),
                    model_id: model.id,
                    free: model.free,
                });
            }
        }
        if choices.is_empty() {
            return Err(AccordError::invalid(
                "No models available; run /model refresh first",
            ));
        }
        let selected_connection = self.store.selected_connection()?;
        let current_connection = selected_connection
            .as_ref()
            .map(|id| id.as_str().to_owned())
            .or_else(|| {
                self.profile
                    .as_ref()
                    .map(|profile| profile.id.as_str().to_owned())
            });
        let current_model = self
            .profile
            .as_ref()
            .and_then(|profile| profile.model_ids.first().cloned());
        let preferred = match (&current_connection, &current_model) {
            (Some(connection), Some(model)) => choices.iter().position(|choice| {
                choice.connection_id.as_str() == connection && &choice.model_id == model
            }),
            _ => None,
        };
        let mut picker = ModelPicker::new(choices, current_connection, current_model);
        picker.refilter(preferred);
        self.model_picker = Some(picker);
        Ok(())
    }

    fn model_picker_key(&mut self, key: KeyEvent) -> Result<()> {
        let control = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let mut chosen: Option<ModelChoice> = None;
        let mut close = false;
        if let Some(picker) = self.model_picker.as_mut() {
            match key.code {
                KeyCode::Esc => close = true,
                KeyCode::Enter => chosen = picker.selected_choice(),
                KeyCode::Up => picker.selected = picker.selected.saturating_sub(1),
                KeyCode::Down => {
                    picker.selected =
                        (picker.selected + 1).min(picker.filtered.len().saturating_sub(1));
                }
                KeyCode::PageUp => picker.selected = picker.selected.saturating_sub(10),
                KeyCode::PageDown => {
                    picker.selected =
                        (picker.selected + 10).min(picker.filtered.len().saturating_sub(1));
                }
                KeyCode::Home => picker.selected = 0,
                KeyCode::End => picker.selected = picker.filtered.len().saturating_sub(1),
                KeyCode::Backspace | KeyCode::Delete => {
                    picker.query.pop();
                    picker.refilter(None);
                }
                KeyCode::Char('u') if control => {
                    picker.query.clear();
                    picker.refilter(None);
                }
                KeyCode::Char(ch) if !control && !alt => {
                    picker.query.push(ch);
                    picker.refilter(None);
                }
                _ => {}
            }
        }
        if let Some(choice) = chosen {
            self.set_model_choice(choice)?;
        } else if close {
            self.model_picker = None;
        }
        Ok(())
    }

    fn model_picker_click(&mut self, choice_index: usize) -> Result<()> {
        let mut apply = None;
        if let Some(picker) = self.model_picker.as_mut()
            && let Some(position) = picker
                .filtered
                .iter()
                .position(|index| *index == choice_index)
        {
            if position == picker.selected {
                apply = picker.choices.get(choice_index).cloned();
            } else {
                picker.selected = position;
            }
        }
        if let Some(choice) = apply {
            self.set_model_choice(choice)?;
        }
        Ok(())
    }

    fn model_picker_move(&mut self, delta: isize) {
        if let Some(picker) = self.model_picker.as_mut()
            && !picker.filtered.is_empty()
        {
            let next = (picker.selected as isize + delta)
                .clamp(0, picker.filtered.len().saturating_sub(1) as isize)
                as usize;
            picker.selected = next;
        }
    }

    fn set_model_choice(&mut self, choice: ModelChoice) -> Result<()> {
        let mut profile = self
            .store
            .get(&choice.connection_id)?
            .ok_or_else(|| AccordError::invalid("Connection no longer exists"))?;
        profile.model_ids.retain(|model| model != &choice.model_id);
        profile.model_ids.insert(0, choice.model_id.clone());
        self.store.save(&profile, None)?;
        if self.store.selected_connection()?.as_ref() != Some(&choice.connection_id) {
            self.store.select_connection(&choice.connection_id)?;
        }
        self.sync_profile()?;
        self.model_picker = None;
        self.set_notice(
            format!("Model: {} · {}", choice.model_id, choice.connection_name),
            Tone::Success,
        );
        Ok(())
    }

    fn open_sessions(&mut self) -> Result<()> {
        if self.pending.is_some() || self.council_run.is_some() {
            return Err(AccordError::invalid(
                "Stop the current response before browsing sessions.",
            ));
        }
        let all = self.session_entries(false)?;
        let mut browser = SessionBrowser {
            all,
            ..SessionBrowser::default()
        };
        browser.refilter(true);
        let current = self.session.id.clone();
        if let Some(position) = browser
            .filtered
            .iter()
            .position(|index| browser.all[*index].id == current)
        {
            browser.selected = position;
        }
        self.session_browser = browser;
        self.open(Page::Sessions)?;
        self.load_session_preview();
        Ok(())
    }

    fn session_entries(&self, archived: bool) -> Result<Vec<SessionMeta>> {
        let mut all: Vec<SessionMeta> = self
            .session_store
            .list_by_archive(archived)?
            .into_iter()
            .filter(|meta| {
                archived || meta.pinned || meta.turns > 0 || !meta.first_message.trim().is_empty()
            })
            .collect();
        all.sort_by(|left, right| {
            right.pinned.cmp(&left.pinned).then_with(|| {
                right
                    .updated_at
                    .cmp(&left.updated_at)
                    .then_with(|| right.created_at.cmp(&left.created_at))
            })
        });
        Ok(all)
    }

    fn refresh_sessions(&mut self, archived: bool) -> Result<()> {
        let all = self.session_entries(archived)?;
        let selected = self
            .session_browser
            .selected_meta()
            .map(|meta| meta.id.clone());
        self.session_browser.all = all;
        self.session_browser.archived = archived;
        self.session_browser.preview_id = None;
        self.session_browser.refilter(false);
        if let Some(position) = self
            .session_browser
            .filtered
            .iter()
            .position(|index| Some(&self.session_browser.all[*index].id) == selected.as_ref())
        {
            self.session_browser.selected = position;
        }
        self.load_session_preview();
        Ok(())
    }

    fn archive_selected_session(&mut self) -> Result<()> {
        if let Some(meta) = self.session_browser.selected_meta() {
            self.session_store
                .set_archived(&meta.id, !self.session_browser.archived)?;
            self.refresh_sessions(self.session_browser.archived)?;
        }
        Ok(())
    }

    fn load_session_preview(&mut self) {
        let Some(meta) = self.session_browser.selected_meta().cloned() else {
            self.session_browser.preview = None;
            self.session_browser.preview_id = None;
            return;
        };
        if self.session_browser.preview_id.as_deref() == Some(meta.id.as_str()) {
            return;
        }
        let preview = match self.session_store.load(&meta.id) {
            Ok((_, state)) => SessionPreview::from_state(meta.clone(), state),
            Err(_) => SessionPreview::from_meta(meta.clone()),
        };
        self.session_browser.preview_id = Some(meta.id);
        self.session_browser.preview = Some(preview);
    }

    fn session_move_selection(&mut self, delta: isize) {
        let len = self.session_browser.filtered.len();
        if len == 0 {
            return;
        }
        let next = (self.session_browser.selected as isize + delta)
            .clamp(0, len.saturating_sub(1) as isize) as usize;
        if next != self.session_browser.selected {
            self.session_browser.selected = next;
            self.load_session_preview();
        }
    }

    fn session_select_position(&mut self, position: usize) -> bool {
        if position < self.session_browser.filtered.len()
            && position != self.session_browser.selected
        {
            self.session_browser.selected = position;
            self.load_session_preview();
            true
        } else {
            false
        }
    }

    fn session_append_query(&mut self, text: &str) {
        let cleaned: String = text.chars().filter(|ch| !ch.is_control()).collect();
        if cleaned.is_empty() {
            return;
        }
        self.session_browser.query.push_str(&cleaned);
        self.session_browser.refilter(true);
        self.load_session_preview();
    }

    fn session_trim_query(&mut self) {
        if self.session_browser.query.pop().is_some() {
            self.session_browser.refilter(true);
            self.load_session_preview();
        }
    }

    fn sessions_key(&mut self, key: KeyEvent) -> Result<()> {
        let control = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        match key.code {
            KeyCode::Char('a') if control => self.archive_selected_session()?,
            KeyCode::Tab => self.refresh_sessions(!self.session_browser.archived)?,
            KeyCode::Char('r') if control => {
                self.refresh_sessions(self.session_browser.archived)?
            }
            KeyCode::Up => self.session_move_selection(-1),
            KeyCode::Down => self.session_move_selection(1),
            KeyCode::PageUp => self.session_move_selection(-8),
            KeyCode::PageDown => self.session_move_selection(8),
            KeyCode::Home => {
                if self.session_browser.selected != 0 && !self.session_browser.filtered.is_empty() {
                    self.session_browser.selected = 0;
                    self.load_session_preview();
                }
            }
            KeyCode::End => {
                let len = self.session_browser.filtered.len();
                if len > 0 && self.session_browser.selected != len - 1 {
                    self.session_browser.selected = len - 1;
                    self.load_session_preview();
                }
            }
            KeyCode::Enter => {
                if let Some(meta) = self.session_browser.selected_meta().cloned() {
                    self.resume_session(&meta.id)?;
                }
            }
            KeyCode::Esc => {
                if !self.session_browser.query.is_empty() {
                    self.session_browser.query.clear();
                    self.session_browser.refilter(true);
                    self.load_session_preview();
                } else {
                    self.open(Page::Chat)?;
                }
            }
            KeyCode::Backspace | KeyCode::Delete => self.session_trim_query(),
            KeyCode::Char('u') if control => {
                if !self.session_browser.query.is_empty() {
                    self.session_browser.query.clear();
                    self.session_browser.refilter(true);
                    self.load_session_preview();
                }
            }
            KeyCode::Char(ch) if !control && !alt => {
                self.session_browser.query.push(ch);
                self.session_browser.refilter(true);
                self.load_session_preview();
            }
            _ => {}
        }
        Ok(())
    }

    fn ensure_session_switch_allowed(&self) -> Result<()> {
        if self.compact_rx.is_some() {
            return Err(AccordError::invalid(
                "Wait for history compaction before switching sessions.",
            ));
        }
        if !self.queued_messages.is_empty() {
            return Err(AccordError::invalid(
                "Send or discard queued messages before switching sessions.",
            ));
        }
        if self.pending.is_some() || self.council_run.is_some() {
            return Err(AccordError::invalid(
                "Stop the current response before switching sessions.",
            ));
        }
        Ok(())
    }

    fn resume_session(&mut self, id: &str) -> Result<()> {
        self.ensure_session_switch_allowed()?;
        let (log, state) = self.session_store.load(id)?;
        self.session = Arc::new(log);
        self.history = state.history.clone();
        *self.todos.lock().unwrap() = state.todos.clone();
        self.turn = state.turn;
        self.council_view = council_view_from_state(&state);
        self.council_output_scroll = 0;
        self.council_workspace.set(false);
        self.input_history = input_history_from_session(&state);
        self.session_state = state;
        self.scroll = 0;
        self.expanded.borrow_mut().clear();
        self.input.clear();
        self.command_index = 0;
        self.reset_history_nav();
        self.open(Page::Chat)?;
        self.sync_profile()?;
        self.output(format!("Resumed session {id}"));
        self.set_notice(format!("Resumed {id}"), Tone::Success);
        Ok(())
    }

    fn command_rewind(&mut self, args: &str) -> Result<()> {
        let tokens: Vec<&str> = args.split_whitespace().collect();
        if tokens.is_empty() {
            let checkpoints = &self.session_state.checkpoints;
            if checkpoints.is_empty() {
                self.output("No rewind checkpoints in this session.");
            } else {
                let mut lines = vec!["Rewind points:".to_owned()];
                for (index, point) in checkpoints.iter().enumerate() {
                    lines.push(format!(
                        "  {} (turn {}) · {} · {}",
                        index + 1,
                        point.turn,
                        point
                            .user_text
                            .lines()
                            .next()
                            .unwrap_or("")
                            .chars()
                            .take(60)
                            .collect::<String>(),
                        point.timestamp
                    ));
                }
                lines.push("Usage: /rewind <point> [code|dialog|both]".to_owned());
                self.output(lines.join("\n"));
            }
            return Ok(());
        }
        let selected: usize = tokens[0]
            .parse()
            .map_err(|_| AccordError::invalid("Rewind point must be a number"))?;
        if selected == 0 || selected > self.session_state.checkpoints.len() {
            return Err(AccordError::invalid("Rewind point out of range"));
        }
        let point = self.session_state.checkpoints[selected - 1].clone();
        let mode = tokens.get(1).copied().unwrap_or("both");
        if !matches!(mode, "code" | "dialog" | "both") {
            return Err(AccordError::invalid(
                "Rewind mode must be code, dialog or both",
            ));
        }
        let rewind_code = matches!(mode, "code" | "both");
        let rewind_dialog = matches!(mode, "dialog" | "both");
        let mut restored_files = 0usize;
        if rewind_code {
            restored_files = self
                .session_store
                .restore_workspace(&self.session.id, point.turn)?;
        }
        let event = SessionEvent::Rewind {
            turn: point.turn,
            code: rewind_code,
            dialog: rewind_dialog,
        };
        let _ = self.session.append(&event);
        self.session_state.apply(&event);
        if rewind_dialog {
            self.history = self.session_state.history.clone();
            self.input_history = input_history_from_session(&self.session_state);
            self.reset_history_nav();
            *self.todos.lock().unwrap() = self.session_state.todos.clone();
            self.turn = self.session_state.turn;
            self.expanded.borrow_mut().clear();
        }
        self.output(format!(
            "Rewound to point {selected} (turn {}): code={} ({} files), dialog={}",
            point.turn, rewind_code, restored_files, rewind_dialog
        ));
        Ok(())
    }

    fn command_doctor(&mut self) -> Result<()> {
        let mut lines = vec![
            format!("AccordCode v{}", env!("CARGO_PKG_VERSION")),
            format!(
                "Executable: {}",
                std::env::current_exe()
                    .map(|path| path.display().to_string())
                    .unwrap_or_else(|_| "unknown".to_owned())
            ),
            format!("Directory: {}", self.cwd),
        ];
        let profiles = self.store.list()?;
        lines.push(format!("Connections: {}", profiles.len()));
        if !Path::new("/usr/bin/secret-tool").is_file() {
            lines.push("Keyring helper: /usr/bin/secret-tool not found".to_owned());
        } else {
            lines.push("Keyring helper: /usr/bin/secret-tool present".to_owned());
        }
        match self.profile.clone() {
            Some(profile) => match self.store.acquire(&profile.id) {
                Ok(lease) => {
                    lines.push(format!(
                        "Key for selected connection: readable ({})",
                        profile.name
                    ));
                    let store = Arc::clone(&self.store);
                    let id = profile.id.clone();
                    let (sender, receiver) = mpsc::unbounded_channel();
                    self.doctor_rx = Some(receiver);
                    tokio::spawn(async move {
                        let result = async {
                                let lease = store.acquire(&id)?;
                                let fetch =
                                    accordcode_gateway::check_connection_detailed(&lease).await?;
                                let headers = accordcode_gateway::headers::last_effective_headers()
                                    .into_iter()
                                    .map(|(name, value)| format!("{name}: {value}"))
                                    .collect::<Vec<_>>()
                                    .join(" · ");
                                Ok(format!(
                                    "Model availability: OK ({} models from {})\nEffective request headers: {headers}",
                                    fetch.models.len(),
                                    fetch.url
                                ))
                            }
                            .await;
                        let _ = sender.send(result);
                        drop(lease);
                        drop(profile);
                    });
                }
                Err(error) => lines.push(format!(
                    "Key for selected connection: FAILED ({})",
                    clean_text(&error.message)
                )),
            },
            None => lines.push("Selected connection: none".to_owned()),
        }
        lines.push(format!(
            "Config: context_window={} hooks={}",
            self.config.context_window,
            self.config.hooks.len()
        ));
        lines.push("Model check running in background…".to_owned());
        self.output(lines.join("\n"));
        Ok(())
    }

    fn start_council(
        &mut self,
        task: String,
        budget: Option<String>,
        no_review: bool,
    ) -> Result<()> {
        if self.council_run.is_some() {
            return Err(AccordError::invalid(
                "Council is already running; press Esc to stop it",
            ));
        }
        if task.trim().is_empty() {
            return Err(AccordError::invalid(
                "Usage: /arena \"<task>\" [--budget <tokens|$>] [--no-review]",
            ));
        }
        self.sync_profile()?;
        let Some(profile) = self.profile.clone() else {
            self.open(Page::Connections)?;
            return Err(AccordError::invalid(
                "Select a connection before starting Council",
            ));
        };
        let model_id = profile
            .model_ids
            .first()
            .cloned()
            .ok_or_else(|| AccordError::invalid("The selected connection has no models"))?;
        let budget_value = match budget {
            Some(value) => Budget::parse(&value)?,
            None => Budget::empty(),
        };
        self.budget = Arc::new(Mutex::new(budget_value));
        self.turn += 1;
        let turn = self.turn;
        self.snapshot_for_turn(turn);
        let event = SessionEvent::UserMessage {
            turn,
            text: format!("[arena] {task}"),
            timestamp: unix_seconds(),
        };
        let _ = self.session.append(&event);
        self.session_state.apply(&event);
        self.council_view = CouncilView {
            phases: Vec::new(),
            current: None,
            diff: String::new(),
            report: String::new(),
            running: true,
            ok: true,
            task: task.clone(),
        };
        self.council_output_scroll = 0;
        let whole = Cancellation::default();
        let phase_cancel = Arc::new(Mutex::new(None));
        let request = CouncilRequest {
            task,
            cwd: std::path::PathBuf::from(&self.cwd),
            main_model: ModelRef {
                connection_id: profile.id.clone(),
                model_id,
            },
            roles: self.config.roles.clone(),
            config: self.config.clone(),
            config_store: Some(Arc::clone(&self.config_store)),
            session: Some(Arc::clone(&self.session)),
            turn,
            budget: Arc::clone(&self.budget),
            whole_cancel: whole.clone(),
            phase_cancel: Arc::clone(&phase_cancel),
            no_review,
            mode: self.mode.council_mode(),
            permission_policy: if self.mode == AccessMode::Write {
                PermissionPolicy::ConfirmWrites
            } else {
                PermissionPolicy::Auto
            },
        };
        let transport = Arc::clone(&self.transport);
        let (sender, replies) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            let forward = sender.clone();
            let result = council_engine::run_council(&transport, request, &mut |event| {
                forward
                    .send(CouncilReply::Event(event))
                    .map_err(|_| AccordError::invalid("Council screen closed"))
            })
            .await;
            let _ = sender.send(CouncilReply::Done(result));
        });
        self.council_run = Some(CouncilRun {
            cancel: whole,
            phase_cancel,
            replies,
        });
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

    fn refresh_open_diff(&mut self) {
        if !self.diff_panel {
            return;
        }
        self.diff_files = commands::git_changed_files(Path::new(&self.cwd));
        if let Some(path) = self.diff_selected_path.as_deref() {
            self.diff_selected = self
                .diff_files
                .iter()
                .position(|file| file == path)
                .unwrap_or(0);
            self.diff_text = commands::git_diff_file(Path::new(&self.cwd), path);
        } else {
            self.diff_text = commands::git_diff(Path::new(&self.cwd));
        }
    }

    fn select_diff_file(&mut self, index: usize) {
        if let Some(path) = self.diff_files.get(index) {
            self.diff_selected = index;
            self.diff_selected_path = Some(path.clone());
            self.diff_text = commands::git_diff_file(Path::new(&self.cwd), path);
        }
    }

    fn chat_key(&mut self, key: KeyEvent) -> Result<()> {
        if self.diff_panel
            && key.modifiers.contains(KeyModifiers::ALT)
            && !self.diff_files.is_empty()
        {
            match key.code {
                KeyCode::Up => {
                    self.select_diff_file(self.diff_selected.saturating_sub(1));
                    return Ok(());
                }
                KeyCode::Down => {
                    self.select_diff_file((self.diff_selected + 1).min(self.diff_files.len() - 1));
                    return Ok(());
                }
                _ => {}
            }
        }

        if key.code == KeyCode::Char('o') && key.modifiers.contains(KeyModifiers::CONTROL) {
            let latest = self
                .chat_lines(80)
                .into_iter()
                .rev()
                .find_map(|line| match line.action {
                    Some(ClickAction::Toggle(key @ CollapseKey::TurnActions(_))) => Some(key),
                    _ => None,
                });
            if let Some(key) = latest {
                self.toggle_block(key);
            } else {
                self.set_notice("No completed actions to expand", Tone::Info);
            }
            return Ok(());
        }
        if key.code == KeyCode::Char('r')
            && key.modifiers.contains(KeyModifiers::CONTROL)
            && self.pending.is_none()
            && self.council_run.is_none()
        {
            self.command_model("refresh")?;
            return Ok(());
        }
        if key.code == KeyCode::Char('l') && key.modifiers.contains(KeyModifiers::CONTROL) {
            self.reset_session()?;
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
                let trimmed = self.input.text().trim().to_owned();
                if self.input.text() == "/skill"
                    && let Some(command) = self.selected_palette_command()
                {
                    return self.run_palette_command(&command);
                }
                if self.input.text().starts_with("/skill ")
                    && let Some(command) = self.selected_palette_command()
                    && command != trimmed
                {
                    self.fill_palette_command(command);
                    return Ok(());
                }
                let home = std::env::var_os("HOME")
                    .map(std::path::PathBuf::from)
                    .unwrap_or_default();
                if let Some(prompt) =
                    commands::custom_prompt(Path::new(&self.cwd), &home, &trimmed)?
                {
                    self.input.set(prompt);
                    self.send()?;
                } else if trimmed.starts_with('/') && !trimmed.contains(char::is_whitespace) {
                    if let Some(command) = self.selected_palette_command() {
                        self.run_palette_command(&command)?;
                    } else if let Some(command) = Self::exact_chat_command(self.input.text()) {
                        self.execute_chat_command(command)?;
                    } else {
                        self.send()?;
                    }
                } else if trimmed.starts_with('/')
                    && let Some((command, args)) = trimmed.split_once(char::is_whitespace)
                {
                    self.execute_chat_command_args(command, args.trim())?;
                } else if let Some(command) = Self::exact_chat_command(self.input.text()) {
                    self.execute_chat_command(command)?;
                } else {
                    self.send()?;
                }
            }
            KeyCode::Esc => {
                if self.editing_queue() {
                    self.input.clear();
                    self.command_index = 0;
                    self.reset_history_nav();
                    self.set_notice("Queue edit cancelled", Tone::Info);
                } else if let Some(pending) = &self.pending {
                    crate::tools::cancel_session_terminals(&self.session.id);
                    pending.cancel.cancel();
                    self.set_notice("Stopping response…", Tone::Info);
                } else if !self.queued_messages.is_empty() {
                    self.queued_messages.clear();
                    self.set_notice("Queued messages discarded", Tone::Info);
                } else if !self.chat_palette().is_empty() {
                    self.input.clear();
                    self.command_index = 0;
                    self.reset_history_nav();
                }
            }
            KeyCode::Tab if !self.chat_palette().is_empty() => {
                if let Some(command) = self.selected_palette_command() {
                    self.fill_palette_command(command);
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

    fn execute_council_command(&mut self, command: &str) -> Result<()> {
        let command = command.trim();
        if command.is_empty() {
            return Ok(());
        }
        if command == "/arena-view" {
            self.council_input.clear();
            self.command_index = 0;
            return self.open(Page::ArenaView);
        }
        if command == "/chat" || command == "/council" || command == "/arena" {
            if let Some(run) = &self.council_run {
                run.cancel.cancel();
                if let Ok(slot) = run.phase_cancel.lock()
                    && let Some(phase) = slot.as_ref()
                {
                    phase.cancel();
                }
                self.set_notice("Council stopped.", Tone::Info);
            }
            self.council_input.clear();
            self.command_index = 0;
            return self.open(Page::Chat);
        }
        if self.council_run.is_some() {
            self.set_notice(
                "Council is running — wait, Esc stops it, Ctrl+Esc stops the current phase.",
                Tone::Info,
            );
            return Ok(());
        }
        if command.starts_with('/') {
            let (name, args) = command
                .split_once(char::is_whitespace)
                .unwrap_or((command, ""));
            match name {
                "/chat" => self.open(Page::Chat)?,
                "/connections" => self.open(Page::Connections)?,
                "/arena-view" => self.open(Page::ArenaView)?,
                "/arena" | "/council" => {
                    let (task, budget, no_review) = parse_arena_args(args)?;
                    self.start_council(task, budget, no_review)?;
                }
                _ => self.command_outside_chat_editor(name, args.trim())?,
            }
        } else {
            self.start_council(command.to_owned(), None, false)?;
        }
        self.council_input.clear();
        self.command_index = 0;
        Ok(())
    }

    fn council_key(&mut self, key: KeyEvent) -> Result<()> {
        match key.code {
            KeyCode::BackTab => self.cycle_mode()?,
            KeyCode::Tab if key.modifiers.contains(KeyModifiers::SHIFT) => self.cycle_mode()?,
            KeyCode::Tab => {
                if let Some(command) = self.selected_council_palette_command() {
                    self.council_input.set(command.to_owned());
                    self.command_index = 0;
                }
            }
            KeyCode::Enter
                if key.modifiers.intersects(
                    KeyModifiers::SHIFT | KeyModifiers::ALT | KeyModifiers::CONTROL,
                ) =>
            {
                if self.council_input.newline(INPUT_LIMIT) {
                    self.command_index = 0;
                }
            }
            KeyCode::Char('j') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                if self.council_input.newline(INPUT_LIMIT) {
                    self.command_index = 0;
                }
            }
            KeyCode::Enter => {
                let mut command = self.council_input.text().trim().to_owned();
                if command.is_empty() {
                    return Ok(());
                }
                if command.starts_with('/') && !command.contains(char::is_whitespace) {
                    if let Some(selected) = self.selected_council_palette_command() {
                        command = selected.to_owned();
                    } else if let Some(exact) = Self::exact_chat_command(&command) {
                        command = exact.to_owned();
                    }
                }
                self.execute_council_command(&command)?;
            }
            KeyCode::Esc => {
                if let Some(run) = &self.council_run {
                    run.cancel.cancel();
                    if let Ok(slot) = run.phase_cancel.lock()
                        && let Some(phase) = slot.as_ref()
                    {
                        phase.cancel();
                    }
                    self.set_notice("Stopping Council…", Tone::Info);
                } else if !self.council_palette().is_empty() {
                    self.council_input.clear();
                    self.command_index = 0;
                } else {
                    return self.open(Page::Chat);
                }
            }
            KeyCode::Up => {
                if !self.council_palette_step(-1) {
                    self.council_input.move_up_line();
                }
            }
            KeyCode::Down => {
                if !self.council_palette_step(1) {
                    self.council_input.move_down_line();
                }
            }
            KeyCode::PageUp => {
                if self.council_workspace.get() {
                    self.council_output_scroll = self.council_output_scroll.saturating_sub(12);
                } else {
                    self.scroll = self.scroll.saturating_add(12);
                }
            }
            KeyCode::PageDown => {
                if self.council_workspace.get() {
                    self.council_output_scroll = self.council_output_scroll.saturating_add(12);
                } else {
                    self.scroll = self.scroll.saturating_sub(12);
                }
            }
            _ => {
                if self.council_input.apply_key(key, INPUT_LIMIT) {
                    self.command_index = 0;
                }
            }
        }
        Ok(())
    }

    fn editing_queue(&self) -> bool {
        self.input.text().split_whitespace().next() == Some("/queue")
    }

    fn send(&mut self) -> Result<()> {
        self.send_with_draft(true)
    }

    fn send_with_draft(&mut self, submit_draft: bool) -> Result<()> {
        if self.compact_rx.is_some() {
            return Err(AccordError::invalid(
                "Wait for history compaction before sending a prompt.",
            ));
        }
        if !submit_draft && (self.pending.is_some() || self.queued_messages.is_empty()) {
            return Ok(());
        }
        if self.pending.is_some() {
            if self.input.text().trim().is_empty() {
                return Ok(());
            }
            if self.queued_messages.len() >= MAX_QUEUED_MESSAGES {
                self.set_notice("Queue is full (8 messages)", Tone::Warning);
                return Ok(());
            }
            self.queued_messages.push_back(self.input.take());
            self.reset_history_nav();
            self.command_index = 0;
            self.set_notice("Message queued for the next turn", Tone::Info);
            return Ok(());
        }
        if self.input.text().trim().is_empty() && self.queued_messages.is_empty() {
            return Ok(());
        }
        self.sync_profile()?;
        let Some(profile) = self.profile.clone() else {
            self.open(Page::Connections)?;
            return Err(AccordError::invalid(
                "Select a connection before sending a message",
            ));
        };
        let model_id = profile
            .model_ids
            .first()
            .cloned()
            .ok_or_else(|| AccordError::invalid("The selected connection has no models"))?;
        // Validate before consuming either the queue head or the current draft.
        let outgoing = self
            .queued_messages
            .front()
            .map_or(self.input.text(), String::as_str)
            .trim()
            .to_owned();
        let review = outgoing.split_whitespace().next() == Some("/review");
        let isolated = outgoing.split_whitespace().next() == Some("/agent");
        let prompt = if isolated {
            commands::agent_prompt(outgoing["/agent".len()..].trim())?
        } else if review {
            commands::review_prompt(Path::new(&self.cwd), outgoing["/review".len()..].trim())?
        } else {
            outgoing.clone()
        };
        // A failed request may occupy one extra slot ahead of a full queue.
        let keep_draft = self.queued_messages.len() > MAX_QUEUED_MESSAGES;
        let submit_draft = submit_draft && !keep_draft;
        let request = if self.queued_messages.is_empty() {
            self.input.take()
        } else {
            if submit_draft && !self.input.text().trim().is_empty() {
                self.queued_messages.push_back(self.input.take());
            }
            self.queued_messages.pop_front().unwrap_or_default()
        };
        if submit_draft {
            self.reset_history_nav();
            self.command_index = 0;
        }
        if self.input_history.last().map(String::as_str) != Some(outgoing.as_str()) {
            self.input_history.push(outgoing.clone());
            if self.input_history.len() > MAX_INPUT_HISTORY {
                self.input_history.remove(0);
                self.history_index = self.history_index.map(|index| index.saturating_sub(1));
            }
        }
        self.turn += 1;
        let turn = self.turn;
        self.snapshot_for_turn(turn);
        let event = SessionEvent::UserMessage {
            turn,
            text: outgoing.clone(),
            timestamp: unix_seconds(),
        };
        let deferred = agent::has_prompt_hook(&self.config);
        if !deferred {
            let _ = self.session.append(&event);
            self.session_state.apply(&event);
        }
        let mut messages = self.history.clone();
        messages.push(Message {
            role: MessageRole::User,
            content: vec![ContentBlock::Text {
                text: prompt.clone(),
            }],
        });
        let transport = Arc::clone(&self.transport);
        let extra = match self.mode {
            _ if review || isolated => None,
            AccessMode::Plan => Some("Plan mode: read-only. Inspect files with read_file/read_files/file_outline/glob/grep and Git with git_inspect, produce a concrete ordered plan and do not modify files or run shell commands.".to_owned()),
            _ => self.mode.system_prompt(&self.cwd),
        };
        let system = agent::base_system_prompt(&self.cwd, extra.as_deref());
        let mut run_config = self.config.clone();
        run_config.context_window =
            crate::models::context_window(&profile, &model_id, run_config.context_window).0;
        let run = AgentRun {
            fallback_model: None,
            model: ModelRef {
                connection_id: profile.id.clone(),
                model_id: model_id.clone(),
            },
            connection_id: profile.id.as_str().to_owned(),
            system,
            messages,
            cwd: std::path::PathBuf::from(&self.cwd),
            role: "assistant".to_owned(),
            turn,
            read_only: review || self.mode == AccessMode::Plan,
            allowed_tools: if review {
                Some(vec![])
            } else {
                self.mode.allowed_tools()
            },
            permission_policy: if self.mode == AccessMode::Write {
                PermissionPolicy::ConfirmWrites
            } else {
                PermissionPolicy::Auto
            },
            session: Some(Arc::clone(&self.session)),
            config: run_config,
            config_store: Some(Arc::clone(&self.config_store)),
            todos: Arc::clone(&self.todos),
            budget: Arc::clone(&self.budget),
            max_output_tokens: 8192,
            timeout_ms: 180_000,
            max_iterations: 50,
            temperature: None,
        };
        let (sender, replies) = mpsc::unbounded_channel();
        let cancel = Cancellation::default();
        let worker_cancel = cancel.clone();
        tokio::spawn(async move {
            if deferred {
                if let Err(error) =
                    agent::check_prompt(&run.config, &run.cwd, turn, &prompt, worker_cancel.clone())
                        .await
                {
                    let _ = sender.send(Reply::Done(Err(error)));
                    return;
                }
                if let Some(session) = &run.session {
                    let _ = session.append(&event);
                }
                if sender.send(Reply::Accepted(event)).is_err() {
                    return;
                }
            }
            let forward = sender.clone();
            let result = agent::run_chat(
                &transport,
                run,
                isolated.then_some(outgoing.as_str()),
                worker_cancel,
                &mut |event| {
                    forward
                        .send(Reply::Event(event))
                        .map_err(|_| AccordError::invalid("Chat screen closed"))
                },
            )
            .await;
            let _ = sender.send(Reply::Done(result));
        });
        self.pending = Some(Pending {
            request,
            text: String::new(),
            reasoning: String::new(),
            cancel,
            replies,
            started: Instant::now(),
            generated_chars: 0,
            chunks: VecDeque::new(),
            metrics: None,
        });
        self.anim_poll = Instant::now();
        if keep_draft && !self.input.is_empty() {
            self.set_notice("Queue full · draft kept in editor", Tone::Warning);
        } else {
            self.clear_notice();
        }
        self.scroll = 0;
        Ok(())
    }

    fn tick(&mut self) -> bool {
        let mut redraw = false;
        if self
            .notice
            .as_ref()
            .is_some_and(|notice| notice.created.elapsed() >= Duration::from_secs(4))
        {
            self.notice = None;
            redraw = true;
        }
        let compact_result = self
            .compact_rx
            .as_mut()
            .and_then(|receiver| receiver.try_recv().ok());
        if let Some(result) = compact_result {
            self.compact_rx = None;
            match result {
                Ok((summary, kept, compacted)) => {
                    let todos = self.todos.lock().unwrap().clone();
                    let event = SessionEvent::Compaction {
                        turn: self.turn,
                        summary: summary.clone(),
                        messages: kept.clone(),
                        todos,
                    };
                    let _ = self.session.append(&event);
                    self.session_state.apply(&event);
                    self.history = kept;
                    self.set_notice(
                        format!("Compacted {compacted} messages into a summary."),
                        Tone::Success,
                    );
                }
                Err(error) => {
                    self.set_notice(
                        format!("Compaction failed: {}", clean_text(&error.message)),
                        Tone::Error,
                    );
                }
            }
            redraw = true;
        }
        if let Some(rx) = &mut self.plugins_rx {
            let result = match rx.try_recv() {
                Ok(result) => Some(result),
                Err(oneshot::error::TryRecvError::Empty) => None,
                Err(oneshot::error::TryRecvError::Closed) => {
                    Some(Err(AccordError::invalid("Plugin operation interrupted")))
                }
            };
            if let Some(result) = result {
                self.plugins_rx = None;
                self.notice = None;
                self.skill_choices.borrow_mut().take();
                match result {
                    Ok(text) => self.output(text),
                    Err(error) => self.output(clean_text(&error.message)),
                }
                redraw = true;
            }
        }
        let doctor_result = self
            .doctor_rx
            .as_mut()
            .and_then(|receiver| receiver.try_recv().ok());
        if let Some(result) = doctor_result {
            self.doctor_rx = None;
            match result {
                Ok(text) => {
                    self.output(text);
                    self.set_notice("Doctor check complete", Tone::Success);
                }
                Err(error) => {
                    self.output(format!(
                        "Model availability: FAILED ({})",
                        clean_text(&error.message)
                    ));
                    self.set_notice("Doctor: model check failed", Tone::Error);
                }
            }
            redraw = true;
        }
        let refresh_results: Vec<Result<String>> = self
            .refresh_rx
            .as_mut()
            .map(|receiver| {
                let mut results = Vec::new();
                while let Ok(result) = receiver.try_recv() {
                    results.push(result);
                }
                results
            })
            .unwrap_or_default();
        for result in refresh_results {
            match result {
                Ok(message) => {
                    let _ = self.config_store.refresh(&mut self.config);
                    let _ = self.sync_profile();
                    let _ = message;
                    redraw = true;
                }
                Err(error) => {
                    self.set_notice(clean_text(&error.message), Tone::Warning);
                    redraw = true;
                }
            }
        }
        if self.pending.is_some() && self.anim_poll.elapsed() >= Duration::from_millis(80) {
            self.anim_poll = Instant::now();
            redraw = true;
        }
        if self.council_run.is_some() && self.anim_poll.elapsed() >= Duration::from_millis(80) {
            self.anim_poll = Instant::now();
            redraw = true;
        }
        redraw
    }

    fn collect_council(&mut self) -> bool {
        let Some(mut run) = self.council_run.take() else {
            return false;
        };
        let mut changed = false;
        let mut done = false;
        while let Ok(reply) = run.replies.try_recv() {
            changed = true;
            match reply {
                CouncilReply::Event(CouncilEvent::PhaseStart {
                    role,
                    phase,
                    model,
                    read_only,
                }) => {
                    self.council_view.phases.push(PhaseView {
                        role: role.clone(),
                        phase: phase.clone(),
                        model: model.clone(),
                        status: "running".to_owned(),
                        started_at: Some(Instant::now()),
                        ..PhaseView::default()
                    });
                    self.council_view.current = Some(self.council_view.phases.len() - 1);
                    let label = if phase.eq_ignore_ascii_case(&role) {
                        council_role_label(&role)
                    } else {
                        format!("{} · {phase}", council_role_label(&role))
                    };
                    self.set_notice(format!("{label} started…"), Tone::Info);
                    let _ = read_only;
                }
                CouncilReply::Event(CouncilEvent::Agent { event }) => match event {
                    AgentEvent::ToolOutput { .. } => {}
                    AgentEvent::TextDelta(text) => {
                        if let Some(index) = self.council_view.current
                            && let Some(view) = self.council_view.phases.get_mut(index)
                        {
                            view.text.push_str(&text);
                        }
                    }
                    AgentEvent::ReasoningDelta(text) => {
                        if let Some(index) = self.council_view.current
                            && let Some(view) = self.council_view.phases.get_mut(index)
                        {
                            if view.reasoning_break {
                                if !view.reasoning.is_empty() {
                                    view.reasoning.push_str("\n\n");
                                }
                                view.reasoning_break = false;
                            }
                            view.reasoning.push_str(&text);
                        }
                    }
                    AgentEvent::ToolStart {
                        id,
                        name,
                        description,
                        ..
                    } => {
                        if let Some(index) = self.council_view.current
                            && let Some(view) = self.council_view.phases.get_mut(index)
                        {
                            view.tools.push(CouncilToolTrace {
                                id,
                                name,
                                description,
                                output: String::new(),
                                is_error: false,
                            });
                        }
                    }
                    AgentEvent::ToolResult {
                        id,
                        name,
                        output,
                        is_error,
                        ..
                    } => {
                        if let Some(index) = self.council_view.current
                            && let Some(view) = self.council_view.phases.get_mut(index)
                        {
                            if let Some(entry) =
                                view.tools.iter_mut().rev().find(|entry| entry.id == id)
                            {
                                entry.output = truncate_trace_output(&output);
                                entry.is_error = is_error;
                            } else {
                                view.tools.push(CouncilToolTrace {
                                    id,
                                    name,
                                    description: String::new(),
                                    output: truncate_trace_output(&output),
                                    is_error,
                                });
                            }
                            view.reasoning_break = true;
                        }
                        self.refresh_open_diff();
                    }
                    AgentEvent::PermissionRequest {
                        call_id: _,
                        tool,
                        description,
                        pattern,
                        one_time,
                        reply,
                    } => {
                        self.permission_focus = 0;
                        self.permission_prompt = Some(PermissionPrompt {
                            tool,
                            description,
                            pattern,
                            one_time,
                            reply: Some(reply),
                        });
                    }
                    AgentEvent::Metrics(metrics) => {
                        if let Some(index) = self.council_view.current
                            && let Some(view) = self.council_view.phases.get_mut(index)
                        {
                            view.metrics = Some(metrics.clone());
                        }
                        self.session_state.apply(&SessionEvent::UsageRecord {
                            turn: self.turn,
                            metrics,
                        });
                    }
                    AgentEvent::Notice { text, tone } => {
                        self.set_notice(text, tone);
                    }
                    AgentEvent::VendorReasoningDelta(_)
                    | AgentEvent::MessageComplete { .. }
                    | AgentEvent::Finished { .. } => {}
                },
                CouncilReply::Event(CouncilEvent::PhaseDone {
                    role,
                    phase,
                    status,
                    text,
                    reasoning,
                    metrics,
                }) => {
                    if let Some(index) = self.council_view.current
                        && let Some(view) = self.council_view.phases.get_mut(index)
                    {
                        view.status = status.clone();
                        view.text = text.clone();
                        view.reasoning = reasoning.clone();
                        view.metrics = metrics;
                    }
                    let label = if phase.eq_ignore_ascii_case(&role) {
                        council_role_label(&role)
                    } else {
                        format!("{} · {phase}", council_role_label(&role))
                    };
                    let tone = match status.as_str() {
                        "completed" => Tone::Success,
                        "cancelled" => Tone::Warning,
                        "failed" => Tone::Error,
                        _ => Tone::Info,
                    };
                    self.set_notice(format!("{label} {status}"), tone);
                }
                CouncilReply::Event(CouncilEvent::Diff { text }) => {
                    self.council_view.diff.push_str(&text);
                }
                CouncilReply::Event(CouncilEvent::Finished {
                    ok,
                    interrupted,
                    report,
                }) => {
                    self.council_view.running = false;
                    self.council_view.ok = ok;
                    self.council_view.report = report;
                    self.council_output_scroll = 0;
                    if let Ok((_, state)) = self.session_store.load(&self.session.id) {
                        self.session_state = state;
                        *self.todos.lock().unwrap() = self.session_state.todos.clone();
                    }
                    if interrupted {
                        self.set_notice("Council stopped.", Tone::Info);
                    } else if ok {
                        self.set_notice("Council finished.", Tone::Success);
                    } else {
                        self.set_notice("Council finished with issues.", Tone::Warning);
                    }
                }
                CouncilReply::Done(result) => {
                    self.permission_prompt = None;
                    self.council_view.running = false;
                    match result {
                        Ok(summary) => {
                            if self.council_view.report.is_empty() {
                                self.council_view.report = summary.report;
                            }
                            self.council_view.ok = summary.ok;
                        }
                        Err(error) => {
                            self.council_view.ok = false;
                            self.council_view.report = clean_text(&error.message);
                            self.set_notice(clean_text(&error.message), Tone::Error);
                        }
                    }
                    done = true;
                    break;
                }
            }
        }
        if !done {
            self.council_run = Some(run);
        }
        changed
    }

    fn collect(&mut self) -> bool {
        let Some(mut pending) = self.pending.take() else {
            return false;
        };
        let mut changed = false;
        let mut done = false;
        let mut run_queued = false;
        let mut finished_ok = true;
        while let Ok(reply) = pending.replies.try_recv() {
            changed = true;
            match reply {
                Reply::Accepted(event) => {
                    self.session_state.apply(&event);
                }
                Reply::Event(AgentEvent::TextDelta(text)) => {
                    let chars = text.chars().count();
                    push_chunk(&mut pending, chars);
                    pending.text.push_str(&text);
                }
                Reply::Event(
                    AgentEvent::ReasoningDelta(text) | AgentEvent::VendorReasoningDelta(text),
                ) => {
                    let chars = text.chars().count();
                    push_chunk(&mut pending, chars);
                    pending.reasoning.push_str(&text);
                }
                Reply::Event(AgentEvent::ToolStart {
                    id,
                    name,
                    description: _,
                    input,
                }) => {
                    pending.text.clear();
                    pending.reasoning.clear();
                    let event = SessionEvent::ToolCall {
                        turn: self.turn,
                        id,
                        name,
                        input,
                    };
                    self.session_state.apply(&event);
                }
                Reply::Event(AgentEvent::ToolOutput { text, .. }) => {
                    pending.text.push_str(&crate::terminal::clean_text(&text))
                }
                Reply::Event(AgentEvent::ToolResult {
                    id,
                    name,
                    output,
                    is_error,
                    diff,
                    duration_ms,
                }) => {
                    pending.text.clear();
                    let event = SessionEvent::ToolResult {
                        turn: self.turn,
                        id,
                        name,
                        output,
                        is_error,
                        diff,
                        duration_ms,
                    };
                    self.session_state.apply(&event);
                    self.refresh_open_diff();
                }
                Reply::Event(AgentEvent::PermissionRequest {
                    call_id: _,
                    tool,
                    description,
                    pattern,
                    one_time,
                    reply,
                }) => {
                    self.permission_focus = 0;
                    self.permission_prompt = Some(PermissionPrompt {
                        tool,
                        description,
                        pattern,
                        one_time,
                        reply: Some(reply),
                    });
                }
                Reply::Event(AgentEvent::Metrics(metrics)) => {
                    pending.metrics = Some(metrics.clone());
                    self.session_state.apply(&SessionEvent::UsageRecord {
                        turn: self.turn,
                        metrics,
                    });
                }
                Reply::Event(AgentEvent::MessageComplete {
                    message,
                    reasoning,
                    interrupted,
                }) => {
                    pending.text.clear();
                    pending.reasoning.clear();
                    self.session_state.apply(&SessionEvent::AssistantMessage {
                        turn: self.turn,
                        message,
                        reasoning,
                        interrupted,
                    });
                }
                Reply::Event(AgentEvent::Notice { text, tone }) => {
                    self.set_notice(text, tone);
                }
                Reply::Event(AgentEvent::Finished { interrupted, ok }) => {
                    finished_ok = ok && !interrupted;
                    if interrupted || !ok {
                        self.set_notice("Response stopped.", Tone::Info);
                    }
                }
                Reply::Done(result) => {
                    self.permission_prompt = None;
                    let _ = self.config_store.refresh(&mut self.config);
                    match result {
                        Ok(result) => {
                            run_queued = finished_ok && !result.interrupted;
                            self.history = result.messages;
                            if let Ok((_, state)) = self.session_store.load(&self.session.id) {
                                self.session_state = state;
                                self.history = self.session_state.history.clone();
                                *self.todos.lock().unwrap() = self.session_state.todos.clone();
                            }
                            if result.interrupted {
                                self.set_notice("Response stopped.", Tone::Info);
                            }
                        }
                        Err(error) => {
                            if !pending.request.is_empty() {
                                if self.input.is_empty() && self.queued_messages.is_empty() {
                                    let request = std::mem::take(&mut pending.request);
                                    self.input.set(request);
                                } else {
                                    self.pending_click = None;
                                    self.input.shift_queue_target(self.queued_messages.len());
                                    self.queued_messages
                                        .push_front(std::mem::take(&mut pending.request));
                                }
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
                                created: Instant::now(),
                            });
                            if let Ok((_, state)) = self.session_store.load(&self.session.id) {
                                self.session_state = state;
                                self.history = self.session_state.history.clone();
                            }
                        }
                    }
                    done = true;
                    break;
                }
            }
        }
        if !done {
            self.pending = Some(pending);
        } else if run_queued && !self.queued_messages.is_empty() {
            self.pending_click = None;
            if self.editing_queue() {
                self.set_notice(
                    "Queue paused · finish edit, then Enter to continue",
                    Tone::Info,
                );
                return true;
            }
            if let Err(error) = self.send_with_draft(false) {
                self.set_notice(clean_text(&error.message), Tone::Error);
            }
        }
        changed
    }

    fn render(&self, frame: &mut Frame) {
        self.hit_regions.borrow_mut().clear();
        self.sidebar_area.set(Rect::default());
        let [header, body, footer] = Layout::vertical([
            Constraint::Length(if frame.area().height >= 24 && frame.area().width >= 80 {
                4
            } else {
                2
            }),
            Constraint::Min(4),
            Constraint::Length(1),
        ])
        .areas(frame.area());
        self.render_header(frame, header);
        match self.page {
            Page::Chat => {
                let sidebar_width = if self.sessions_sidebar && body.width >= 48 {
                    (body.width / 3).clamp(18, 32)
                } else {
                    0
                };
                let [sidebar, chat] =
                    Layout::horizontal([Constraint::Length(sidebar_width), Constraint::Min(1)])
                        .areas(body);
                if sidebar_width > 0 {
                    self.sidebar_area.set(sidebar);
                    self.render_session_list(frame, sidebar);
                }
                let chat = if self.sessions_sidebar && body.width < 48 {
                    let [hint, rest] =
                        Layout::vertical([Constraint::Length(1), Constraint::Min(1)]).areas(chat);
                    frame.render_widget(Paragraph::new("Open /sessions for full list"), hint);
                    rest
                } else {
                    chat
                };
                self.render_chat(frame, chat);
                let toggle = Rect {
                    x: body.right().saturating_sub(3),
                    y: header.y,
                    width: 3.min(body.width),
                    height: 1,
                };
                frame.render_widget(
                    Paragraph::new(if self.sessions_sidebar {
                        " ◀ "
                    } else {
                        " ▶ "
                    }),
                    toggle,
                );
                self.add_hit(toggle, ClickAction::ToggleSessions);
            }
            Page::Connections => self.settings.render(frame, body, &self.store),
            Page::Council => self.render_council(frame, body),
            Page::ArenaView => self.render_arena_view(frame, body),
            Page::Sessions => self.render_sessions(frame, body),
        }
        if self.model_picker.is_some() {
            self.render_model_picker(frame, body);
        }
        self.render_footer(frame, footer);
        if self.help_open {
            self.render_help(frame, frame.area());
        }
        if self.memory_editor.is_some() {
            self.render_memory_editor(frame, frame.area());
        }
        self.render_trust_prompt(frame, frame.area());
        self.capture_screen_view(frame);
    }

    fn capture_screen_view(&self, frame: &mut Frame<'_>) {
        let area = frame.area();
        if area.width == 0 || area.height == 0 {
            return;
        }
        let lines = extract_screen_lines(frame.buffer_mut(), area);
        *self.select_view.borrow_mut() = SelectView {
            page: Some(self.page),
            x: area.x,
            y: area.y,
            width: area.width,
            height: area.height,
            scroll: 0,
            lines: lines.clone(),
        };
        if let Some(selection) = &self.selection
            && selection.page == self.page
        {
            apply_selection_to_buffer(frame.buffer_mut(), area, &lines, selection);
        }
    }

    fn render_model_picker(&self, frame: &mut Frame<'_>, area: Rect) {
        let Some(picker) = &self.model_picker else {
            return;
        };
        if area.width < 12 || area.height < 5 {
            return;
        }
        enum PickerRow {
            Group { name: String, count: usize },
            Model { choice: usize },
        }
        let mut counts: HashMap<&str, usize> = HashMap::new();
        for index in &picker.filtered {
            if let Some(choice) = picker.choices.get(*index) {
                *counts.entry(choice.connection_id.as_str()).or_default() += 1;
            }
        }
        let mut rows: Vec<PickerRow> = Vec::new();
        let mut current_group: Option<&str> = None;
        for index in &picker.filtered {
            let Some(choice) = picker.choices.get(*index) else {
                continue;
            };
            let connection = choice.connection_id.as_str();
            if current_group != Some(connection) {
                rows.push(PickerRow::Group {
                    name: clean_text(&choice.connection_name),
                    count: counts.get(connection).copied().unwrap_or(0),
                });
                current_group = Some(connection);
            }
            rows.push(PickerRow::Model { choice: *index });
        }
        let selected_choice = picker.filtered.get(picker.selected).copied();
        let selected_row = rows
            .iter()
            .position(|row| matches!(row, PickerRow::Model { choice } if Some(*choice) == selected_choice))
            .unwrap_or(0);
        let width = area
            .width
            .saturating_sub(8)
            .clamp(36, 86)
            .min(area.width)
            .max(1);
        let desired = u16::try_from(rows.len().saturating_add(4).max(8)).unwrap_or(u16::MAX);
        let max_height = area.height.saturating_sub(2).max(5).min(area.height);
        let height = desired.min(max_height).max(1);
        let popup = Rect {
            x: area.x + area.width.saturating_sub(width) / 2,
            y: area.y + area.height.saturating_sub(height) / 2,
            width,
            height,
        };
        frame.render_widget(Clear, popup);
        let block = tui_theme::panel(
            "Models",
            Some(if width >= 64 {
                "type to filter · ↑↓ select · Enter use · Esc close"
            } else {
                "↑↓ Enter Esc"
            }),
            true,
        );
        let inner = block.inner(popup);
        frame.render_widget(block, popup);
        if inner.width == 0 || inner.height == 0 {
            return;
        }
        let search_area = Rect {
            x: inner.x,
            y: inner.y,
            width: inner.width,
            height: 1,
        };
        let mut search_spans = vec![Span::styled("⌕  ", tui_theme::accent_bold())];
        if picker.query.is_empty() {
            search_spans.push(Span::styled(
                if inner.width < 37 {
                    "Filter models…"
                } else {
                    "Filter models by name or provider…"
                }
                .to_owned(),
                tui_theme::muted(),
            ));
        } else {
            search_spans.push(Span::styled(
                tui_layout::tail(&picker.query, usize::from(inner.width.saturating_sub(4))),
                tui_theme::text(),
            ));
        }
        let cursor_offset = if picker.query.is_empty() {
            0
        } else {
            Span::raw(picker.query.as_str()).width()
        };
        frame.render_widget(Paragraph::new(Line::from(search_spans)), search_area);
        frame.set_cursor_position((
            search_area
                .x
                .saturating_add(3)
                .saturating_add(u16::try_from(cursor_offset).unwrap_or(u16::MAX))
                .min(search_area.right().saturating_sub(1)),
            search_area.y,
        ));
        if inner.height >= 2 {
            frame.render_widget(
                Paragraph::new(tui_theme::rule(usize::from(inner.width))),
                Rect {
                    x: inner.x,
                    y: inner.y + 1,
                    width: inner.width,
                    height: 1,
                },
            );
        }
        let list_area = Rect {
            x: inner.x,
            y: inner.y + 2,
            width: inner.width,
            height: inner.height.saturating_sub(2),
        };
        if list_area.height == 0 || list_area.width == 0 {
            return;
        }
        if rows.is_empty() {
            frame.render_widget(
                Paragraph::new(Line::from(vec![
                    Span::raw("  "),
                    Span::styled(
                        "No models match your search.".to_owned(),
                        tui_theme::muted(),
                    ),
                ])),
                list_area,
            );
            return;
        }
        let visible = usize::from(list_area.height);
        let start = if rows.len() <= visible {
            0
        } else {
            selected_row
                .saturating_sub(visible / 2)
                .min(rows.len().saturating_sub(visible))
        };
        let width = usize::from(list_area.width);
        for (offset, row) in rows.iter().skip(start).take(visible).enumerate() {
            let y = list_area.y + u16::try_from(offset).unwrap_or(u16::MAX);
            match row {
                PickerRow::Group { name, count } => {
                    let count_text = format!("{count}");
                    let label = format!(
                        "  {}",
                        truncate_to_width(name, width.saturating_sub(5 + count_text.len()))
                    );
                    let used = Span::raw(label.clone()).width();
                    let gap = width
                        .saturating_sub(used + Span::raw(count_text.clone()).width() + 2)
                        .max(1);
                    let line = Line::from(vec![
                        Span::styled(label, tui_theme::accent_bold()),
                        Span::raw(" ".repeat(gap)),
                        Span::styled(count_text, tui_theme::muted()),
                        Span::raw("  "),
                    ]);
                    frame.render_widget(
                        Paragraph::new(line),
                        Rect {
                            x: list_area.x,
                            y,
                            width: list_area.width,
                            height: 1,
                        },
                    );
                }
                PickerRow::Model { choice } => {
                    let choice_index = *choice;
                    let Some(choice) = picker.choices.get(choice_index) else {
                        continue;
                    };
                    let is_selected = selected_choice == Some(choice_index);
                    let is_current = picker.is_current(choice);
                    let base = if is_selected {
                        tui_theme::selected_row()
                    } else {
                        Style::default()
                    };
                    let marker = if is_selected { "▸ " } else { "  " };
                    let marker_style = if is_selected {
                        tui_theme::accent_bold()
                    } else {
                        Style::default()
                    };
                    let dot = if is_current { "● " } else { "  " };
                    let mut badges: Vec<Span<'static>> = Vec::new();
                    if choice.free {
                        badges.push(Span::styled("free".to_owned(), Style::default().fg(ACTIVE)));
                    }
                    if is_current {
                        badges.push(Span::styled(
                            "current".to_owned(),
                            Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
                        ));
                    }
                    let badge_width = if badges.is_empty() {
                        0
                    } else {
                        badges.iter().map(Span::width).sum::<usize>() + 2 * (badges.len() - 1)
                    };
                    let fixed = 4usize;
                    let budget = width
                        .saturating_sub(fixed + badge_width + usize::from(!badges.is_empty()))
                        .max(4);
                    let model_name = tui_layout::tail(&clean_text(&choice.model_id), budget);
                    let model_style = if is_selected {
                        tui_theme::accent_bold()
                    } else {
                        Style::default()
                            .fg(tui_theme::TEXT)
                            .add_modifier(Modifier::BOLD)
                    };
                    let mut spans = vec![
                        Span::styled(marker.to_owned(), marker_style),
                        Span::styled(
                            dot.to_owned(),
                            Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
                        ),
                        Span::styled(model_name, model_style),
                    ];
                    if !badges.is_empty() {
                        let used = spans.iter().map(Span::width).sum::<usize>() + badge_width;
                        spans.push(Span::raw(" ".repeat(width.saturating_sub(used).max(1))));
                        for (index, badge) in badges.into_iter().enumerate() {
                            if index > 0 {
                                spans.push(Span::raw("  "));
                            }
                            spans.push(badge);
                        }
                    }
                    let line = tui_theme::pad_line(Line::from(spans).style(base), width, base);
                    frame.render_widget(
                        Paragraph::new(line),
                        Rect {
                            x: list_area.x,
                            y,
                            width: list_area.width,
                            height: 1,
                        },
                    );
                    self.add_hit(
                        Rect {
                            x: list_area.x,
                            y,
                            width: list_area.width,
                            height: 1,
                        },
                        ClickAction::ModelChoice(choice_index),
                    );
                }
            }
        }
    }

    fn render_sessions(&self, frame: &mut Frame<'_>, area: Rect) {
        let mut content = tui_theme::inset(area, 1, 1, 1);
        if content.height > 1 {
            let archived = self.session_browser.archived;
            let labels = [
                (
                    if archived { "Active" } else { "Archived" },
                    "Tab",
                    ClickAction::SessionsArchived,
                ),
                (
                    if archived { "Restore" } else { "Archive" },
                    "Ctrl-A",
                    ClickAction::SessionArchive,
                ),
                ("Refresh", "Ctrl-R", ClickAction::SessionsRefresh),
            ];
            let mut x = content.x;
            for (label, shortcut, action) in labels {
                let mut spans = vec![Span::styled(label, tui_theme::label())];
                if content.width >= 49 {
                    spans.push(Span::styled(format!(" {shortcut}"), tui_theme::muted()));
                }
                let line = Line::from(spans);
                let width = (line.width() as u16 + 2).min(content.right().saturating_sub(x));
                if width == 0 {
                    break;
                }
                let button = Rect::new(x, content.y, width, 1);
                frame.render_widget(Paragraph::new(line), button);
                self.add_hit(button, action);
                x += width;
            }
            content.y += 1;
            content.height -= 1;
        }
        if content.width == 0 || content.height == 0 {
            return;
        }
        if content.width >= 88 {
            let list_width = (content.width * 46 / 100).clamp(36, 68);
            let [list_area, preview_area] =
                Layout::horizontal([Constraint::Length(list_width), Constraint::Min(30)])
                    .areas(content);
            self.render_session_list(frame, list_area);
            self.render_session_preview(frame, preview_area);
        } else {
            self.render_session_list(frame, content);
        }
    }

    fn render_session_list(&self, frame: &mut Frame<'_>, area: Rect) {
        let browser = &self.session_browser;
        let detail = if browser.query.is_empty() {
            format!("{} saved · recent first", browser.all.len())
        } else {
            format!(
                "{} of {} matches",
                browser.filtered.len(),
                browser.all.len()
            )
        };
        let block = tui_theme::panel(
            if browser.archived {
                "Archived sessions"
            } else {
                "Sessions"
            },
            (area.width >= 44).then_some(detail.as_str()),
            true,
        );
        let inner = block.inner(area);
        frame.render_widget(block, area);
        if inner.width == 0 || inner.height == 0 {
            return;
        }
        let mut search_spans = vec![Span::styled(" ⌕ ", tui_theme::accent_bold())];
        if browser.query.is_empty() {
            search_spans.push(Span::styled(
                if self.page == Page::Sessions {
                    "Type to search sessions…"
                } else {
                    "Click a session to resume"
                }
                .to_owned(),
                tui_theme::muted(),
            ));
        } else {
            search_spans.push(Span::styled(
                tui_layout::tail(&browser.query, usize::from(inner.width.saturating_sub(4))),
                tui_theme::text(),
            ));
        }
        let cursor_offset = if browser.query.is_empty() {
            0
        } else {
            Span::raw(browser.query.as_str()).width()
        };
        frame.render_widget(
            Paragraph::new(Line::from(search_spans)),
            Rect {
                x: inner.x,
                y: inner.y,
                width: inner.width,
                height: 1,
            },
        );
        if self.page == Page::Sessions {
            frame.set_cursor_position((
                inner
                    .x
                    .saturating_add(3)
                    .saturating_add(u16::try_from(cursor_offset).unwrap_or(u16::MAX))
                    .min(inner.right().saturating_sub(1)),
                inner.y,
            ));
        }
        if inner.height >= 2 {
            frame.render_widget(
                Paragraph::new(tui_theme::rule(usize::from(inner.width))),
                Rect {
                    x: inner.x,
                    y: inner.y + 1,
                    width: inner.width,
                    height: 1,
                },
            );
        }
        let list = Rect {
            x: inner.x,
            y: inner.y + 2,
            width: inner.width,
            height: inner.height.saturating_sub(2),
        };
        if list.height == 0 || list.width == 0 {
            return;
        }
        if browser.all.is_empty() {
            frame.render_widget(
                Paragraph::new(Text::from(vec![
                    Line::from(""),
                    Line::styled("No saved sessions yet", tui_theme::label()),
                    Line::styled(
                        "Start a chat and it will appear here to resume later.",
                        tui_theme::muted(),
                    ),
                ]))
                .wrap(Wrap { trim: false }),
                list,
            );
            return;
        }
        if browser.filtered.is_empty() {
            let line = format!("No sessions match “{}”", browser.query.trim());
            frame.render_widget(
                Paragraph::new(Line::styled(line, tui_theme::muted())),
                Rect {
                    x: list.x + 1,
                    y: list.y,
                    width: list.width.saturating_sub(1),
                    height: 1,
                },
            );
            return;
        }
        let visible_rows = (usize::from(list.height) / 2).max(1);
        let total = browser.filtered.len();
        let start = browser
            .selected
            .saturating_sub(visible_rows / 2)
            .min(total.saturating_sub(visible_rows));
        let now = unix_seconds();
        let mut y = list.y;
        for position in start..total.min(start + visible_rows) {
            if y + 2 > list.bottom() {
                break;
            }
            let meta = &browser.all[browser.filtered[position]];
            let selected = position == browser.selected;
            let current = meta.id == self.session.id;
            let base = if selected {
                tui_theme::selected_row()
            } else {
                Style::default()
            };
            let time = format_relative_time(meta.updated_at, now);
            let title = meta
                .first_message
                .lines()
                .map(str::trim)
                .find(|line| !line.is_empty())
                .unwrap_or("Untitled session");
            let title = truncate_to_width(
                &format!(
                    "{}{}",
                    if meta.pinned { "★ " } else { "" },
                    clean_text(title)
                ),
                usize::from(list.width).saturating_sub(Span::raw(time.as_str()).width() + 4),
            );
            let marker = if selected {
                "▸ "
            } else if current {
                "● "
            } else {
                "  "
            };
            let marker_style = if selected {
                tui_theme::accent_bold()
            } else if current {
                Style::default().fg(ACTIVE)
            } else {
                Style::default()
            };
            let title_style = if selected {
                Style::default()
                    .fg(tui_theme::TEXT)
                    .add_modifier(Modifier::BOLD)
            } else {
                tui_theme::text()
            };
            let title_width = Span::raw(title.as_str()).width();
            let time_width = Span::raw(time.as_str()).width();
            let gap = usize::from(list.width)
                .saturating_sub(2 + title_width + time_width)
                .max(1);
            let row = Line::from(vec![
                Span::styled(marker.to_owned(), marker_style),
                Span::styled(title, title_style),
                Span::raw(" ".repeat(gap)),
                Span::styled(time, tui_theme::muted()),
            ])
            .style(base);
            let row = tui_theme::pad_line(row, usize::from(list.width), base);
            frame.render_widget(
                Paragraph::new(row),
                Rect {
                    x: list.x,
                    y,
                    width: list.width,
                    height: 1,
                },
            );
            let cost = meta.calculated_cost().map_or_else(
                || "cost unavailable".into(),
                |n| format!("calc {}", crate::pricing::format_calculated_usd(n)),
            );
            let kind = if meta.has_council { "Council" } else { "Chat" };
            let mut subtitle = format!(
                "  {kind} · {} · {} · {} {} · {} · {}",
                cost,
                meta.exact_input_tokens()
                    .zip(meta.exact_output_tokens())
                    .map_or_else(
                        || "tokens unavailable".into(),
                        |(i, o)| format!("{} tok", i.saturating_add(o))
                    ),
                meta.turns,
                if meta.turns == 1 { "turn" } else { "turns" },
                clean_text(&meta.model),
                pretty_home_path(&meta.cwd)
            );
            if current {
                subtitle.push_str(" · current");
            }
            let subtitle = truncate_to_width(&subtitle, usize::from(list.width));
            let row = tui_theme::pad_line(
                Line::from(Span::styled(subtitle, tui_theme::muted())).style(base),
                usize::from(list.width),
                base,
            );
            frame.render_widget(
                Paragraph::new(row),
                Rect {
                    x: list.x,
                    y: y + 1,
                    width: list.width,
                    height: 1,
                },
            );
            self.add_hit(
                Rect {
                    x: list.x,
                    y,
                    width: list.width,
                    height: 2,
                },
                ClickAction::SessionSelect(position),
            );
            y += 2;
        }
    }

    fn render_session_preview(&self, frame: &mut Frame<'_>, area: Rect) {
        let block = tui_theme::panel("Preview", Some("Enter to resume"), false);
        let inner = block.inner(area);
        frame.render_widget(block, area);
        if inner.width == 0 || inner.height == 0 {
            return;
        }
        let width = usize::from(inner.width).max(1);
        let Some(preview) = &self.session_browser.preview else {
            frame.render_widget(
                Paragraph::new(Line::styled(
                    "Select a session to preview it.",
                    tui_theme::muted(),
                )),
                inner,
            );
            return;
        };
        let mut lines: Vec<Line<'static>> = Vec::new();
        let now = unix_seconds();
        push_preview_kv(&mut lines, "Session", &preview.meta.id, width);
        push_preview_kv(
            &mut lines,
            "Directory",
            &pretty_home_path(&preview.meta.cwd),
            width,
        );
        push_preview_kv(&mut lines, "Model", &clean_text(&preview.meta.model), width);
        push_preview_kv(
            &mut lines,
            "Updated",
            &format!(
                "{} · {}",
                format_relative_time(preview.meta.updated_at, now),
                format_date(preview.meta.updated_at, now)
            ),
            width,
        );
        let mut turns = format!(
            "{} {} · {} todos",
            preview.meta.turns,
            if preview.meta.turns == 1 {
                "turn"
            } else {
                "turns"
            },
            preview.todo_count
        );
        if preview.meta.has_council {
            turns.push_str(" · Council");
        }
        push_preview_kv(&mut lines, "Turns", &turns, width);
        let mut tokens = preview
            .meta
            .exact_input_tokens()
            .zip(preview.meta.exact_output_tokens())
            .map_or_else(
                || "Unavailable".into(),
                |(i, o)| format!("{} · in {i} · out {o}", i.saturating_add(o)),
            );
        if preview.meta.usage_complete && preview.meta.cached_input_tokens > 0 {
            tokens.push_str(&format!(" · cached {}", preview.meta.cached_input_tokens));
        }
        push_preview_kv(&mut lines, "Tokens (reported)", &tokens, width);
        let cost = preview.meta.calculated_cost().map_or_else(
            || "Unavailable".into(),
            crate::pricing::format_calculated_usd,
        );
        push_preview_kv(&mut lines, "Calculated cost", &cost, width);
        lines.push(Line::from(""));
        lines.push(Line::styled("Conversation", tui_theme::accent_bold()));
        if preview.messages.is_empty() {
            lines.push(Line::styled("  (no messages yet)", tui_theme::muted()));
        } else if preview.omitted > 0 {
            lines.push(Line::styled(
                format!("  … {} earlier messages", preview.omitted),
                tui_theme::muted(),
            ));
        }
        for message in &preview.messages {
            let text: String = clean_text(&message.text).chars().take(600).collect();
            match &message.role {
                PreviewRole::User => push_preview_block(
                    &mut lines,
                    " ❯ ",
                    tui_theme::accent_bold(),
                    &text,
                    tui_theme::text(),
                    width,
                ),
                PreviewRole::Assistant => push_preview_block(
                    &mut lines,
                    " ⏺ ",
                    Style::default().fg(ACTIVE).add_modifier(Modifier::BOLD),
                    &text,
                    tui_theme::text(),
                    width,
                ),
                PreviewRole::Council { role, status } => {
                    lines.push(Line::from(vec![
                        Span::raw(" "),
                        Span::styled("◆ ", tui_theme::accent_bold()),
                        Span::styled(council_role_label(role), tui_theme::label()),
                        Span::styled(
                            format!(" · {status}"),
                            Style::default().fg(council_status_color(status)),
                        ),
                    ]));
                    push_preview_block(
                        &mut lines,
                        "   ",
                        tui_theme::muted(),
                        &text,
                        tui_theme::text(),
                        width,
                    );
                }
            }
        }
        self.record_view(Page::Sessions, inner, 0, &lines);
        frame.render_widget(Paragraph::new(Text::from(lines)), inner);
    }

    fn render_trust_prompt(&self, frame: &mut Frame<'_>, area: Rect) {
        if !self.trust_prompt {
            return;
        }
        let width = area.width.saturating_sub(4).clamp(1, 78).min(area.width);
        let height = 8.min(area.height);
        if width < 20 || height < 5 {
            return;
        }
        let popup = Rect {
            x: area.x + area.width.saturating_sub(width) / 2,
            y: area.y + area.height.saturating_sub(height) / 2,
            width,
            height,
        };
        frame.render_widget(Clear, popup);
        let block = tui_theme::panel(
            "Trust this directory?",
            (width >= 56).then_some("←/→ choose · Enter confirm"),
            true,
        );
        let inner = block.inner(popup);
        frame.render_widget(block, popup);
        if inner.width == 0 || inner.height == 0 {
            return;
        }
        let text = format!(
            "Do you trust the files in this folder?\n{}",
            tui_layout::tail(&clean_text(&self.cwd), usize::from(inner.width))
        );
        let top_height = inner.height.saturating_sub(2).max(1);
        frame.render_widget(
            Paragraph::new(text)
                .wrap(Wrap { trim: false })
                .style(tui_theme::text()),
            Rect {
                x: inner.x,
                y: inner.y,
                width: inner.width,
                height: top_height,
            },
        );
        let labels: [(ClickAction, &str, bool); 2] = [
            (
                ClickAction::TrustAccept,
                if inner.width < 32 {
                    " Yes (y) "
                } else {
                    " Yes, trust (y) "
                },
                self.trust_focus == 0,
            ),
            (
                ClickAction::TrustDecline,
                if inner.width < 32 {
                    " No (n) "
                } else {
                    " No, exit (n) "
                },
                self.trust_focus == 1,
            ),
        ];
        let y = inner.y + inner.height.saturating_sub(1);
        let mut spans = Vec::new();
        let mut cursor = 0u16;
        for (index, (action, label, focused)) in labels.into_iter().enumerate() {
            if index > 0 {
                spans.push(Span::raw("  "));
                cursor = cursor.saturating_add(2);
            }
            let width = u16::try_from(Span::raw(label).width()).unwrap_or(u16::MAX);
            if cursor.saturating_add(width) > inner.width {
                break;
            }
            let style = if focused {
                Style::default()
                    .bg(ACCENT)
                    .fg(Color::Rgb(24, 24, 28))
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default()
                    .bg(tui_theme::SELECTED_BG)
                    .fg(tui_theme::TEXT)
                    .add_modifier(Modifier::BOLD)
            };
            spans.push(Span::styled(label.to_owned(), style));
            self.add_hit(
                Rect {
                    x: inner.x.saturating_add(cursor),
                    y,
                    width,
                    height: 1,
                },
                action,
            );
            cursor = cursor.saturating_add(width);
        }
        frame.render_widget(
            Paragraph::new(Line::from(spans)),
            Rect {
                x: inner.x,
                y,
                width: inner.width,
                height: 1,
            },
        );
    }

    fn render_memory_editor(&self, frame: &mut Frame, area: Rect) {
        let popup = Rect {
            x: area.x + area.width / 12,
            y: area.y + area.height / 8,
            width: area.width.saturating_sub(area.width / 6),
            height: area.height.saturating_sub(area.height / 4),
        };
        frame.render_widget(Clear, popup);
        let block = tui_theme::panel(
            "Project memory (AGENTS.md)",
            Some("Ctrl+S save · Esc cancel"),
            true,
        );
        let inner = block.inner(popup);
        frame.render_widget(block, popup);
        if let Some(editor) = &self.memory_editor
            && !inner.is_empty()
        {
            let layout = editor.visual_lines(usize::from(inner.width).max(1));
            let first = (layout.cursor_row + 1).saturating_sub(usize::from(inner.height));
            frame.set_cursor_position((
                inner.x + layout.cursor_col.min(usize::from(inner.width - 1)) as u16,
                inner.y + (layout.cursor_row - first) as u16,
            ));
            let lines: Vec<Line<'static>> = layout
                .lines
                .iter()
                .skip(first)
                .take(usize::from(inner.height))
                .map(|line| Line::styled(line.clone(), tui_theme::text()))
                .collect();
            frame.render_widget(Paragraph::new(Text::from(lines)), inner);
        }
    }

    fn render_header(&self, frame: &mut Frame, area: Rect) {
        // The four pixel agents from assets/accordcode-mascot.svg.
        const MASCOT: [(&str, &str); 4] = [
            ("▄▀█▀▄", "█▀█▀█"),
            ("▀▀▀▀▀", "▀▀▀▀▀"),
            ("▄█▀█▄", "█▀▄▀█"),
            ("▀▀▀▀▀", "▀▀▀▀▀"),
        ];
        let mascot_width = 12;
        let brand = vec![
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
        let offset = if area.height >= 4 { mascot_width } else { 1 };
        let cwd = Line::from(vec![
            Span::styled(
                tui_layout::tail(
                    &clean_text(&self.cwd),
                    usize::from(area.width.saturating_sub(offset + 20)),
                ),
                tui_theme::muted(),
            ),
            Span::styled(
                format!(
                    "  ·  session {}",
                    self.session.id.chars().take(8).collect::<String>()
                ),
                tui_theme::muted(),
            ),
        ]);
        if area.height >= 4 {
            for (row, (left, right)) in MASCOT.iter().enumerate() {
                let (left_color, right_color) = if row < 2 {
                    (Color::Rgb(52, 211, 153), Color::Rgb(56, 189, 248))
                } else {
                    (Color::Rgb(167, 139, 250), Color::Rgb(251, 191, 36))
                };
                frame.render_widget(
                    Paragraph::new(Line::from(vec![
                        Span::styled(*left, Style::default().fg(left_color)),
                        Span::raw(" "),
                        Span::styled(*right, Style::default().fg(right_color)),
                    ])),
                    Rect {
                        x: area.x,
                        y: area.y + row as u16,
                        width: area.width.min(mascot_width),
                        height: 1,
                    },
                );
            }
        }
        frame.render_widget(
            Paragraph::new(Line::from(brand)),
            Rect {
                x: area.x.saturating_add(offset.min(area.width)),
                y: area.y + u16::from(area.height >= 4),
                width: area.width.saturating_sub(offset),
                height: 1,
            },
        );
        if area.height >= 2 {
            frame.render_widget(
                Paragraph::new(cwd),
                Rect {
                    x: area.x.saturating_add(offset.min(area.width)),
                    y: area.y + 1 + u16::from(area.height >= 4),
                    width: area.width.saturating_sub(offset),
                    height: 1,
                },
            );
        }
    }

    fn render_footer(&self, frame: &mut Frame, area: Rect) {
        let mut left = if let Some(notice) = &self.notice {
            tui_theme::status_line(&notice.text, notice.tone)
        } else if self.page == Page::Connections {
            if !self.settings.message().is_empty() {
                tui_theme::status_line(self.settings.message(), self.settings.message_tone())
            } else {
                self.settings.hints(area.width)
            }
        } else if self.page == Page::Sessions {
            let items = tui_layout::responsive_hint_items(
                area.width,
                &[
                    ("↑↓", "select"),
                    ("Enter", "resume"),
                    ("type", "search"),
                    ("Esc", "cancel"),
                ],
            );
            tui_theme::hint_bar(&items)
        } else if area.width < 64 {
            Line::styled(
                format!(
                    " {}",
                    self.mode
                        .label()
                        .split_whitespace()
                        .next()
                        .unwrap_or_default()
                ),
                tui_theme::accent_bold(),
            )
        } else {
            self.mode.line(&self.preferences.label("mode", "Shift+Tab"))
        };
        if left.width() > usize::from(area.width) {
            frame.render_widget(
                Paragraph::new(Line::styled(
                    truncate_to_width(&left.to_string(), usize::from(area.width)),
                    left.spans.first().map_or_else(Style::default, |s| s.style),
                )),
                area,
            );
            return;
        }
        let left_width = left.width();
        if matches!(self.page, Page::Chat | Page::Council | Page::ArenaView)
            && self.notice.is_none()
            && self.model_picker.is_none()
        {
            let width =
                u16::try_from(left_width.min(usize::from(area.width))).unwrap_or(area.width);
            self.add_hit(
                Rect {
                    x: area.x,
                    y: area.y,
                    width,
                    height: 1,
                },
                ClickAction::CycleMode,
            );
            let reasoning = format!(" · reasoning {}", self.reasoning_label());
            let reasoning_width = Span::raw(reasoning.as_str()).width();
            let remaining = usize::from(area.width).saturating_sub(left_width);
            if reasoning_width + 16 <= remaining {
                self.add_hit(
                    Rect {
                        x: area.x.saturating_add(width),
                        y: area.y,
                        width: u16::try_from(reasoning_width).unwrap_or(0),
                        height: 1,
                    },
                    ClickAction::CycleReasoning,
                );
                left.spans.push(Span::styled(reasoning, tui_theme::muted()));
            }
        }
        let left_width = left.width();
        let available = usize::from(area.width);
        let variants = self.footer_summaries();
        let mut spans = left.spans;
        for right in variants {
            let right_width = right.width();
            if left_width + right_width < available {
                let gap = available.saturating_sub(left_width + right_width);
                if self.page != Page::Connections {
                    let offset = left_width.saturating_add(gap);
                    let mut position = offset;
                    for span in &right.spans {
                        let width = span.width();
                        if width > 0 {
                            let x = u16::try_from(position).unwrap_or(u16::MAX);
                            self.add_hit(
                                Rect {
                                    x: area.x.saturating_add(x),
                                    y: area.y,
                                    width: u16::try_from(width)
                                        .unwrap_or(u16::MAX)
                                        .min(area.width.saturating_sub(x)),
                                    height: 1,
                                },
                                if span.content.starts_with("ctx ")
                                    || span.content.starts_with(" · ctx ")
                                {
                                    ClickAction::OpenContext
                                } else if span.content.starts_with(" · $")
                                    || span.content.starts_with(" · ~$")
                                {
                                    ClickAction::OpenCost
                                } else {
                                    ClickAction::OpenConnections
                                },
                            );
                        }
                        position += width;
                    }
                }
                spans.push(Span::raw(" ".repeat(gap)));
                spans.extend(right.spans);
                break;
            }
        }
        frame.render_widget(Paragraph::new(Line::from(spans)), area);
    }

    fn context_window(&self) -> (u64, bool) {
        self.store
            .selected_connection()
            .ok()
            .flatten()
            .and_then(|id| self.store.get(&id).ok().flatten())
            .and_then(|profile| {
                profile.model_ids.first().map(|model| {
                    crate::models::context_window(&profile, model, self.config.context_window)
                })
            })
            .unwrap_or((self.config.context_window.max(1_000), false))
    }

    fn footer_summaries(&self) -> Vec<Line<'static>> {
        let active = self
            .store
            .selected_connection()
            .ok()
            .flatten()
            .and_then(|id| self.store.get(&id).ok().flatten());
        let mut suffixes = Vec::new();
        if self.scroll > 0 || self.council_output_scroll > 0 {
            suffixes.push(Span::styled(" · ↑ scrolled", tui_theme::muted()));
        }
        let mut lines = Vec::new();
        if let Some(profile) = active {
            let cost = footer_cost(&profile, &self.session_state.metrics, &self.config.prices);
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
            let mut full = head.clone();
            full.push(Span::styled(format!("  {model}"), tui_theme::muted()));
            if let Some(cost) = &cost {
                full.push(Span::styled(format!(" · {cost}"), tui_theme::muted()));
            }
            let (window, provider_limit) =
                crate::models::context_window(&profile, &model, self.config.context_window);
            let usage = self
                .session_state
                .reported_context_usage(profile.id.as_str(), &model);
            let compact_label = usage.map_or_else(|| "ctx —".into(), |n| format!("ctx {n}"));
            let context_label = match (usage, provider_limit) {
                (Some(n), true) => format!(
                    "{compact_label}/{window} ({:.1}%)",
                    n as f64 * 100.0 / window as f64
                ),
                (Some(_), false) => format!("{compact_label}/—"),
                _ => compact_label.clone(),
            };
            let mut with_context = full.clone();
            with_context.push(Span::styled(
                format!(" · {context_label}"),
                tui_theme::muted(),
            ));
            with_context.extend(suffixes.iter().cloned());
            with_context.push(Span::raw(" "));
            lines.push(Line::from(with_context));
            if self.page == Page::Chat {
                let mut short = vec![Span::styled(
                    format!("● {}", tui_layout::tail(&model, 16)),
                    tui_theme::label(),
                )];
                if let Some(cost) = &cost {
                    short.push(Span::styled(format!(" · {cost}"), tui_theme::muted()));
                }
                short.push(Span::styled(
                    format!(" · {context_label}"),
                    tui_theme::muted(),
                ));
                lines.push(Line::from(short));
                lines.push(Line::styled(context_label, tui_theme::muted()));
                lines.push(Line::styled(compact_label, tui_theme::muted()));
            }
            full.extend(suffixes.iter().cloned());
            full.push(Span::raw(" "));
            lines.push(Line::from(full));
            let mut compact = head;
            if let Some(cost) = cost {
                compact.push(Span::styled(format!(" · {cost}"), tui_theme::muted()));
            }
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
            Layout::vertical([Constraint::Min(3), Constraint::Length(composer_height)]).areas(area);
        let content = tui_theme::inset(conversation, 1, u16::from(conversation.height >= 12), 0);
        let width = usize::from(content.width).max(1);
        let rendered = if !self.session_state.transcript.is_empty()
            || self.pending.is_some()
            || !self.queued_messages.is_empty()
        {
            self.chat_lines(width)
        } else {
            Vec::new()
        };
        let lines: Vec<Line<'static>> = rendered.iter().map(|item| item.line.clone()).collect();
        let bottom = lines.len().saturating_sub(usize::from(content.height));
        let follow = bottom.saturating_sub(usize::from(self.scroll));
        self.record_view(Page::Chat, content, follow, &lines);
        for (index, item) in rendered.iter().enumerate() {
            let Some(action) = &item.action else {
                continue;
            };
            if content.width > 0
                && index >= follow
                && index < follow.saturating_add(usize::from(content.height))
            {
                let row = content.y + u16::try_from(index - follow).unwrap_or(u16::MAX);
                let hit_width = u16::try_from(item.line.width())
                    .unwrap_or(content.width)
                    .clamp(1, content.width);
                if let ClickAction::QueueEdit(index) = action
                    && hit_width >= 4
                {
                    self.add_hit(
                        Rect::new(content.x + hit_width - 3, row, 3, 1),
                        ClickAction::QueueRemove(*index),
                    );
                    self.add_hit(Rect::new(content.x, row, hit_width - 3, 1), action.clone());
                    continue;
                }
                self.add_hit(
                    Rect {
                        x: content.x,
                        y: row,
                        width: hit_width,
                        height: 1,
                    },
                    action.clone(),
                );
            }
        }
        if !lines.is_empty() {
            let visible = lines
                .into_iter()
                .skip(follow)
                .take(usize::from(content.height))
                .collect::<Vec<_>>();
            frame.render_widget(Paragraph::new(visible), content);
        }
        self.render_chat_palette(frame, conversation);
        if self.diff_panel && conversation.width >= 16 {
            let width = if conversation.width < 88 {
                conversation.width
            } else {
                conversation.width / 2
            };
            let popup = Rect {
                x: conversation.x + conversation.width - width,
                y: conversation.y + 1,
                width,
                height: conversation.height.saturating_sub(2),
            };
            frame.render_widget(Clear, popup);
            let block = tui_theme::panel("Uncommitted diff", Some("/diff to hide"), false);
            let list_height = (self.diff_files.len() as u16)
                .min(popup.height.saturating_sub(5))
                .min(6);
            let start = self
                .diff_selected
                .saturating_sub(usize::from(list_height.saturating_sub(1)));
            for (row, index) in (start..self.diff_files.len())
                .take(usize::from(list_height))
                .enumerate()
            {
                self.add_hit(
                    Rect {
                        x: popup.x + 1,
                        y: popup.y + 1 + row as u16,
                        width: popup.width.saturating_sub(2),
                        height: 1,
                    },
                    ClickAction::DiffFile(index),
                );
            }
            let mut lines: Vec<Line<'static>> = (start..self.diff_files.len())
                .take(usize::from(list_height))
                .map(|index| {
                    Line::styled(
                        format!(
                            "{} {}",
                            if index == self.diff_selected {
                                "›"
                            } else {
                                " "
                            },
                            tui_layout::tail(
                                &clean_text(&self.diff_files[index]),
                                usize::from(width.saturating_sub(6))
                            )
                        ),
                        if index == self.diff_selected {
                            tui_theme::label()
                        } else {
                            tui_theme::muted()
                        },
                    )
                })
                .collect();
            lines.push(Line::styled(
                "Alt+↑/↓ select · /diff refresh",
                tui_theme::muted(),
            ));
            lines.extend(
                self.diff_text
                    .lines()
                    .map(|line| {
                        let color = if line.starts_with('+') {
                            ACTIVE
                        } else if line.starts_with('-') {
                            ERROR
                        } else {
                            MUTED
                        };
                        Line::styled(clean_text(line), Style::default().fg(color))
                    })
                    .collect::<Vec<_>>(),
            );
            frame.render_widget(
                Paragraph::new(Text::from(lines))
                    .wrap(Wrap { trim: false })
                    .block(block),
                popup,
            );
        }
        self.render_permission_prompt(frame, conversation);
        let composer = tui_theme::inset(composer, 1, 0, 0);
        render_composer(
            frame,
            composer,
            "❯",
            &self.input,
            "Ask anything… / commands",
        );
    }

    fn render_permission_prompt(&self, frame: &mut Frame, conversation: Rect) {
        let Some(prompt) = &self.permission_prompt else {
            return;
        };
        let height = if prompt.description.contains("Proposed change") {
            20
        } else if conversation.width < 60 {
            11
        } else {
            7
        }
        .min(conversation.height);
        if height < 3 || conversation.width < 8 {
            return;
        }
        let popup = Rect {
            x: conversation.x,
            y: conversation.y + conversation.height.saturating_sub(height),
            width: conversation.width,
            height,
        };
        frame.render_widget(Clear, popup);
        let block = tui_theme::panel(
            "Permission required",
            Some("←/→ choose · Enter confirm · Esc stop"),
            true,
        );
        let inner = block.inner(popup);
        frame.render_widget(block, popup);
        if inner.width == 0 || inner.height == 0 {
            return;
        }
        let mut labels: Vec<(ClickAction, &str, bool)> = vec![
            (
                ClickAction::Permission(PermissionReply::Allow),
                if prompt.one_time {
                    " Allow once (y) "
                } else {
                    " Allow (y) "
                },
                self.permission_focus == 0,
            ),
            (
                ClickAction::Permission(PermissionReply::Deny),
                " Deny (n) ",
                self.permission_focus == 1,
            ),
        ];
        if !prompt.one_time {
            labels.extend([
                (
                    ClickAction::Permission(PermissionReply::AllowAlways),
                    " Always allow (a) ",
                    self.permission_focus == 2,
                ),
                (
                    ClickAction::Permission(PermissionReply::DenyAlways),
                    " Always deny (d) ",
                    self.permission_focus == 3,
                ),
            ]);
        }
        labels.push((ClickAction::PermissionCancel, " Stop (Esc) ", false));
        let mut rows: Vec<Vec<(usize, u16, u16)>> = vec![Vec::new()];
        let mut cursor = 0u16;
        for (index, (_, label, _)) in labels.iter().enumerate() {
            let width = u16::try_from(Span::raw(*label).width()).unwrap_or(u16::MAX);
            let separator = if rows.last().is_some_and(|row| !row.is_empty()) {
                1
            } else {
                0
            };
            if cursor.saturating_add(separator).saturating_add(width) > inner.width
                && rows.last().is_some_and(|row| !row.is_empty())
            {
                rows.push(Vec::new());
                cursor = 0;
            }
            let separator = if rows.last().is_some_and(|row| !row.is_empty()) {
                1
            } else {
                0
            };
            let x = cursor.saturating_add(separator);
            rows.last_mut().unwrap().push((index, x, width));
            cursor = x.saturating_add(width);
        }
        let button_rows = rows.len().min(usize::from(inner.height));
        let prompt_height = inner
            .height
            .saturating_sub(u16::try_from(button_rows).unwrap_or(0));
        if prompt_height > 0 {
            let text = if prompt.one_time {
                format!(
                    "{} — {}\nOne-time approval only",
                    prompt.tool, prompt.description
                )
            } else {
                format!(
                    "{} — {}\nRemember as: {}",
                    prompt.tool, prompt.description, prompt.pattern
                )
            };
            frame.render_widget(
                Paragraph::new(text).wrap(Wrap { trim: false }),
                Rect {
                    x: inner.x,
                    y: inner.y,
                    width: inner.width,
                    height: prompt_height,
                },
            );
        }
        let first_row = inner.y
            + inner
                .height
                .saturating_sub(u16::try_from(button_rows).unwrap_or(0));
        for (row_index, row) in rows.iter().take(button_rows).enumerate() {
            let y = first_row + u16::try_from(row_index).unwrap_or(0);
            let mut spans = Vec::new();
            let mut previous_end = 0u16;
            for &(index, x, width) in row {
                if x > previous_end {
                    spans.push(Span::raw(" ".repeat(usize::from(x - previous_end))));
                }
                let (action, label, focused) = &labels[index];
                let style = if *focused {
                    Style::default()
                        .bg(ACCENT)
                        .fg(Color::Rgb(24, 24, 28))
                        .add_modifier(Modifier::BOLD)
                } else if matches!(action, ClickAction::PermissionCancel) {
                    Style::default()
                        .bg(tui_theme::SELECTED_BG)
                        .fg(ERROR)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default()
                        .bg(tui_theme::SELECTED_BG)
                        .fg(tui_theme::TEXT)
                        .add_modifier(Modifier::BOLD)
                };
                spans.push(Span::styled((*label).to_owned(), style));
                self.add_hit(
                    Rect {
                        x: inner.x.saturating_add(x),
                        y,
                        width,
                        height: 1,
                    },
                    action.clone(),
                );
                previous_end = x.saturating_add(width);
            }
            frame.render_widget(
                Paragraph::new(Line::from(spans)),
                Rect {
                    x: inner.x,
                    y,
                    width: inner.width,
                    height: 1,
                },
            );
        }
    }

    fn chat_lines(&self, width: usize) -> Vec<RenderLine> {
        let mut lines = Vec::new();
        let expanded = self.expanded.borrow();
        render_chat_transcript(&mut lines, &self.session_state.transcript, width, &expanded);
        if let Some(pending) = &self.pending {
            let elapsed = pending.started.elapsed();
            let rate = pending
                .chunks
                .front()
                .and_then(|(first, _)| {
                    let seconds = first.elapsed().as_secs_f64();
                    (seconds >= 0.2 && pending.chunks.len() > 1).then(|| {
                        format!(
                            " · {:.1} chars/s (local)",
                            pending.chunks.iter().skip(1).map(|c| c.1).sum::<usize>() as f64
                                / seconds
                        )
                    })
                })
                .unwrap_or_default();
            let label = format!(
                "{} responding {:.1}s{rate}",
                tui_theme::spinner(elapsed.as_millis() as u64 / 80),
                elapsed.as_secs_f32()
            );
            if pending.text.is_empty() && pending.reasoning.is_empty() {
                lines.push(RenderLine {
                    line: Line::from(vec![
                        Span::raw("  "),
                        Span::styled(
                            label,
                            Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
                        ),
                    ]),
                    action: None,
                });
            } else {
                if !pending.reasoning.is_empty() {
                    let key = CollapseKey::PendingReasoning;
                    let is_expanded = block_expanded_in(&expanded, &key);
                    let reasoning_chars = pending.reasoning.chars().count();
                    let header = format!(
                        "{} thinking… · {} chars (local)",
                        if is_expanded { "▾" } else { "▸" },
                        reasoning_chars
                    );
                    lines.push(RenderLine {
                        line: Line::from(vec![
                            Span::raw("  "),
                            Span::styled(header, tui_theme::muted().add_modifier(Modifier::ITALIC)),
                        ]),
                        action: Some(ClickAction::Toggle(key)),
                    });
                    if is_expanded {
                        push_reasoning(&mut lines, &pending.reasoning, width);
                    }
                }
                if !pending.text.is_empty() {
                    push_message_render(
                        &mut lines,
                        &MessageRole::Assistant,
                        &pending.text,
                        Some(&label),
                        width,
                    );
                } else {
                    lines.push(RenderLine {
                        line: Line::from(vec![
                            Span::raw("  "),
                            Span::styled(
                                label,
                                Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
                            ),
                        ]),
                        action: None,
                    });
                }
            }
        }
        if !self.queued_messages.is_empty() {
            lines.push(RenderLine {
                line: Line::from(Span::styled(
                    truncate_to_width(
                        &format!(
                            "  {} queued · {}",
                            self.queued_messages.len(),
                            if self.pending.is_none() {
                                "Enter resume · click to edit · Esc discard"
                            } else {
                                "click to edit · /queue remove|replace"
                            }
                        ),
                        width,
                    ),
                    tui_theme::muted(),
                )),
                action: None,
            });
            for (index, message) in self.queued_messages.iter().enumerate() {
                let preview: String = attachment_tokens(message, &mut 0)
                    .into_iter()
                    .map(|(ch, _)| if ch.is_whitespace() { ' ' } else { ch })
                    .collect();
                let prefix = format!("    {}. ", index + 1);
                lines.push(RenderLine {
                    line: Line::from(Span::styled(
                        format!(
                            "{prefix}{} [×]",
                            truncate_to_width(&preview, width.saturating_sub(prefix.len() + 4))
                        ),
                        tui_theme::muted(),
                    )),
                    action: Some(ClickAction::QueueEdit(index)),
                });
            }
        }
        let mut fitted = Vec::with_capacity(lines.len());
        for item in lines {
            if item.line.width() <= width {
                fitted.push(item)
            } else {
                push_render_line(&mut fitted, item.line, item.action, width);
            }
        }
        fitted
    }

    #[allow(dead_code)]
    fn chat_text(&self, width: usize) -> Text<'static> {
        Text::from(
            self.chat_lines(width)
                .into_iter()
                .map(|item| item.line)
                .collect::<Vec<_>>(),
        )
    }

    fn render_chat_palette(&self, frame: &mut Frame, content_area: Rect) {
        let matches = self.chat_palette();
        self.render_palette(frame, content_area, &matches, self.command_index);
    }

    fn render_palette(
        &self,
        frame: &mut Frame,
        content_area: Rect,
        matches: &[(String, String)],
        selected_index: usize,
    ) {
        if matches.is_empty() || content_area.height < 3 || content_area.width < 12 {
            return;
        }
        let selected = selected_index.min(matches.len() - 1);
        let rows_capacity = usize::from(content_area.height.saturating_sub(2)).max(1);
        let start = selected.saturating_sub(rows_capacity - 1);
        let visible = matches.len().min(rows_capacity);
        let height = u16::try_from(visible + 2)
            .unwrap_or(u16::MAX)
            .min(content_area.height);
        let popup = Rect {
            x: content_area.x,
            y: content_area.y + content_area.height.saturating_sub(height),
            width: content_area.width,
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
            let row = inner.y + u16::try_from(offset.saturating_sub(start)).unwrap_or(u16::MAX);
            if row < inner.bottom() {
                self.add_hit(
                    Rect {
                        x: inner.x,
                        y: row,
                        width: inner.width,
                        height: 1,
                    },
                    ClickAction::PaletteCommand(command.clone()),
                );
            }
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
                    .fg(tui_theme::TEXT)
                    .add_modifier(Modifier::BOLD)
            };
            let spans = vec![
                marker,
                Span::styled(format!("{command:<13} "), command_style),
                Span::styled(description.to_owned(), tui_theme::muted()),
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
            Layout::vertical([Constraint::Min(3), Constraint::Length(composer_height)]).areas(area);
        let content = tui_theme::inset(conversation, 2, 1, 1);
        if self.council_view.phases.is_empty() {
            self.council_workspace.set(false);
            let rendered = self.council_welcome_lines(usize::from(content.width).max(1));
            self.render_council_scrolled(frame, content, rendered);
        } else {
            let workspace = tui_theme::inset(conversation, 1, 1, 1);
            if workspace.width >= 76 && workspace.height >= 16 {
                self.council_workspace.set(true);
                self.render_council_workspace(frame, workspace);
            } else {
                self.council_workspace.set(false);
                let rendered = self.council_transcript_lines(usize::from(content.width).max(1));
                self.render_council_scrolled(frame, content, rendered);
            }
        }
        let matches = self.council_palette();
        let matches: Vec<_> = matches
            .into_iter()
            .map(|(name, description)| (name.to_owned(), description.to_owned()))
            .collect();
        self.render_palette(frame, conversation, &matches, self.command_index);
        if self.diff_panel && conversation.width > 40 {
            let width = conversation.width / 2;
            let popup = Rect {
                x: conversation.x + conversation.width - width,
                y: conversation.y + 1,
                width,
                height: conversation.height.saturating_sub(2),
            };
            frame.render_widget(Clear, popup);
            let block = tui_theme::panel("Uncommitted diff", Some("/diff to hide"), false);
            let lines: Vec<Line<'static>> = self
                .diff_text
                .lines()
                .map(|line| {
                    let color = if line.starts_with('+') {
                        ACTIVE
                    } else if line.starts_with('-') {
                        ERROR
                    } else {
                        MUTED
                    };
                    Line::styled(clean_text(line), Style::default().fg(color))
                })
                .collect();
            frame.render_widget(
                Paragraph::new(Text::from(lines))
                    .wrap(Wrap { trim: false })
                    .block(block),
                popup,
            );
        }
        self.render_permission_prompt(frame, conversation);
        let composer = tui_theme::inset(composer, 1, 0, 0);
        render_composer(
            frame,
            composer,
            "❯",
            &self.council_input,
            "Describe a task for Council… or / for commands",
        );
    }

    fn render_council_scrolled(&self, frame: &mut Frame, content: Rect, rendered: Vec<RenderLine>) {
        let bottom = rendered.len().saturating_sub(usize::from(content.height));
        let follow = bottom.saturating_sub(usize::from(self.scroll));
        for (index, item) in rendered.iter().enumerate() {
            let Some(action) = &item.action else {
                continue;
            };
            if index >= follow && index < follow.saturating_add(usize::from(content.height)) {
                let row = content.y + u16::try_from(index - follow).unwrap_or(u16::MAX);
                let hit_width = u16::try_from(item.line.width())
                    .unwrap_or(content.width)
                    .clamp(1, content.width);
                self.add_hit(
                    Rect {
                        x: content.x,
                        y: row,
                        width: hit_width,
                        height: 1,
                    },
                    action.clone(),
                );
            }
        }
        let lines: Vec<Line<'static>> = rendered.into_iter().map(|item| item.line).collect();
        let paragraph = Paragraph::new(Text::from(lines)).wrap(Wrap { trim: false });
        frame.render_widget(
            paragraph.scroll((u16::try_from(follow).unwrap_or(u16::MAX), 0)),
            content,
        );
    }

    fn council_welcome_lines(&self, width: usize) -> Vec<RenderLine> {
        let mut rendered: Vec<RenderLine> = Vec::new();
        let mut push_line = |line: Line<'static>| {
            rendered.push(RenderLine { line, action: None });
        };
        push_line(Line::styled("Council", tui_theme::accent_bold()));
        push_line(Line::from(""));
        push_line(Line::styled(
            format!(
                "Type a task and press Enter. {} switches auto / write / plan mode for Council.",
                self.preferences.label("mode", "Shift+Tab")
            ),
            tui_theme::text(),
        ));
        push_line(Line::styled(
            "Four live panes open for Planner, Critic, Implementer and Reviewer; the final output appears below them.",
            tui_theme::text(),
        ));
        push_line(Line::styled(
            "Roles: Planner → Critic → Implementer → Reviewer. /roles configures models; /arena \"task\" starts directly.",
            tui_theme::muted(),
        ));
        push_line(Line::from(""));
        push_line(Line::styled(
            "auto: sandboxed tools  ·  write: confirm edits, no shell  ·  plan: read-only",
            tui_theme::muted(),
        ));
        push_line(Line::styled(
            "Esc returns to chat (or cancels a running Council) · /council again also returns to chat · Ctrl+Esc stops only the current phase.",
            tui_theme::muted(),
        ));
        if !self.council_view.report.is_empty() {
            push_line(Line::from(""));
            for line in self.council_view.report.lines() {
                push_line(Line::styled(line.to_owned(), tui_theme::muted()));
            }
        }
        let _ = width;
        rendered
    }

    fn council_transcript_lines(&self, width: usize) -> Vec<RenderLine> {
        let mut rendered: Vec<RenderLine> = Vec::new();
        let expanded = self.expanded.borrow();
        if !self.council_view.task.is_empty() {
            push_message_render(
                &mut rendered,
                &MessageRole::User,
                &self.council_view.task,
                None,
                width,
            );
        }
        if self.council_view.running {
            let completed = self
                .council_view
                .phases
                .iter()
                .filter(|phase| {
                    phase.status == "done" || phase.status == "completed" || phase.status == "ok"
                })
                .count();
            let active = self
                .council_view
                .current
                .and_then(|index| self.council_view.phases.get(index));
            let label = active.map_or_else(
                || "Starting Council".to_owned(),
                |phase| {
                    format!(
                        "Working: {} · {} · {}",
                        phase.role, phase.phase, phase.model
                    )
                },
            );
            push_indented_wrapped(
                &mut rendered,
                "  ",
                &format!("{label} · {completed} phases completed"),
                tui_theme::muted(),
                width,
            );
        }
        for (index, phase) in self.council_view.phases.iter().enumerate() {
            let active = self.council_view.current == Some(index) && phase.status == "running";
            push_council_phase(
                &mut rendered,
                Some(&phase.model),
                &phase.role,
                &phase.phase,
                &phase.status,
                &phase.text,
                &phase.reasoning,
                &phase.tools,
                phase.metrics.as_ref(),
                width,
                &expanded,
                CollapseKey::CouncilReasoning(index),
                CollapseKey::CouncilTools(index),
                active,
            );
        }
        if !self.council_view.diff.trim().is_empty() {
            push_indented_wrapped(&mut rendered, "  ", "diff", tui_theme::label(), width);
            for line in self.council_view.diff.lines().take(120) {
                let color = if line.starts_with('+') {
                    ACTIVE
                } else if line.starts_with('-') {
                    ERROR
                } else {
                    MUTED
                };
                push_indented_wrapped(
                    &mut rendered,
                    "    ",
                    line,
                    Style::default().fg(color),
                    width,
                );
            }
            rendered.push(RenderLine {
                line: Line::from(""),
                action: None,
            });
        }
        if !self.council_view.report.is_empty() {
            if rendered.last().is_some_and(|line| line.line.width() > 0) {
                rendered.push(RenderLine {
                    line: Line::from(""),
                    action: None,
                });
            }
            for (index, line) in self.council_view.report.lines().enumerate() {
                let style = if index == 0 {
                    tui_theme::accent_bold()
                } else {
                    tui_theme::muted()
                };
                push_indented_wrapped(&mut rendered, "  ", line, style, width);
            }
        }
        rendered
    }

    fn render_council_workspace(&self, frame: &mut Frame, area: Rect) {
        let grid_height = (u32::from(area.height) * 56 / 100)
            .max(10)
            .min(u32::from(area.height.saturating_sub(5)));
        let grid_height = u16::try_from(grid_height).unwrap_or(area.height);
        let [grid, output] =
            Layout::vertical([Constraint::Length(grid_height), Constraint::Min(4)]).areas(area);
        let [top, bottom] =
            Layout::vertical([Constraint::Percentage(50), Constraint::Percentage(50)]).areas(grid);
        let [top_left, top_right] =
            Layout::horizontal([Constraint::Percentage(50), Constraint::Percentage(50)]).areas(top);
        let [bottom_left, bottom_right] =
            Layout::horizontal([Constraint::Percentage(50), Constraint::Percentage(50)])
                .areas(bottom);
        let panes: [(Rect, &str, &[&str]); 4] = [
            (top_left, "Planner", &["planner"]),
            (top_right, "Critic", &["critic"]),
            (bottom_left, "Implementer", &["implementer", "fixer"]),
            (bottom_right, "Reviewer", &["reviewer"]),
        ];
        for (rect, title, roles) in panes {
            self.render_council_pane(frame, rect, title, roles);
        }
        self.render_council_output(frame, output);
    }

    fn render_council_pane(&self, frame: &mut Frame, rect: Rect, title: &str, roles: &[&str]) {
        if rect.width < 4 || rect.height < 3 {
            return;
        }
        let matching: Vec<&PhaseView> = self
            .council_view
            .phases
            .iter()
            .filter(|phase| roles.contains(&phase.role.as_str()))
            .collect();
        let active = matching.iter().any(|phase| phase.status == "running");
        let detail = match matching.last() {
            Some(phase) if phase.status == "running" => {
                let spinner = tui_theme::spinner(self.anim_poll.elapsed().as_millis() as u64 / 80);
                let elapsed = phase
                    .started_at
                    .map_or(0, |started| started.elapsed().as_secs());
                format!("{spinner} running {elapsed}s · {}", phase.model)
            }
            Some(phase) => format!("{} · {}", phase.status, phase.model),
            None if self.council_view.running => "waiting".to_owned(),
            None => "not run".to_owned(),
        };
        let block = tui_theme::panel(title, Some(&detail), active);
        let inner = block.inner(rect);
        frame.render_widget(block, rect);
        if inner.width == 0 || inner.height == 0 {
            return;
        }
        let width = usize::from(inner.width).max(1);
        let mut lines: Vec<RenderLine> = Vec::new();
        if matching.is_empty() {
            let text = if self.council_view.running {
                "Waiting for its turn…"
            } else {
                "Not run."
            };
            push_indented_wrapped(&mut lines, "", text, tui_theme::muted(), width);
        } else {
            let count = matching.len();
            for phase in &matching {
                let show_header = count > 1
                    || phase.role != roles[0]
                    || !phase.phase.eq_ignore_ascii_case(&phase.role);
                if show_header {
                    push_render_line(
                        &mut lines,
                        Line::from(vec![
                            Span::styled("◆ ", tui_theme::accent_bold()),
                            Span::styled(council_role_label(&phase.role), tui_theme::label()),
                            Span::styled(format!(" · {}", phase.phase), tui_theme::muted()),
                            Span::styled(
                                format!(" · {}", phase.status),
                                Style::default().fg(council_status_color(&phase.status)),
                            ),
                        ]),
                        None,
                        width,
                    );
                }
                if !phase.reasoning.trim().is_empty() {
                    let reasoning = tail_text_lines(&phase.reasoning, 12);
                    push_reasoning(&mut lines, &reasoning, width);
                }
                if !phase.tools.is_empty() {
                    let failed = phase.tools.iter().filter(|tool| tool.is_error).count();
                    let mut label = format!(
                        "⚙ {} tool call{}",
                        phase.tools.len(),
                        if phase.tools.len() == 1 { "" } else { "s" }
                    );
                    if failed > 0 {
                        label.push_str(&format!(" · {failed} failed"));
                    }
                    if let Some(last) = phase.tools.last() {
                        label.push_str(&format!(" · {}", last.name));
                    }
                    push_render_line(
                        &mut lines,
                        Line::from(Span::styled(label, tui_theme::muted())),
                        None,
                        width,
                    );
                    if let Some(last) = phase.tools.last()
                        && !last.output.trim().is_empty()
                    {
                        let preview = truncate_to_width(
                            &clean_text(last.output.trim().lines().next().unwrap_or("")),
                            width.saturating_sub(4).max(8),
                        );
                        push_indented_wrapped(
                            &mut lines,
                            "  ",
                            &format!("↳ {preview}"),
                            tui_theme::muted(),
                            width,
                        );
                    }
                }
                if !phase.text.trim().is_empty() {
                    let formatted = format_council_phase_markdown(&phase.phase, &phase.text);
                    push_message_render(
                        &mut lines,
                        &MessageRole::Assistant,
                        &formatted,
                        None,
                        width,
                    );
                }
                if phase.status != "running"
                    && let Some(metrics) = &phase.metrics
                {
                    push_indented_wrapped(
                        &mut lines,
                        "",
                        &metrics.tps_text(),
                        tui_theme::muted(),
                        width,
                    );
                }
                lines.push(RenderLine {
                    line: Line::from(""),
                    action: None,
                });
            }
        }
        let inner_height = usize::from(inner.height);
        let start = lines.len().saturating_sub(inner_height);
        let visible: Vec<Line<'static>> = lines
            .into_iter()
            .skip(start)
            .map(|item| item.line)
            .collect();
        frame.render_widget(Paragraph::new(Text::from(visible)), inner);
    }

    fn render_council_output(&self, frame: &mut Frame, rect: Rect) {
        if rect.width < 4 || rect.height < 3 {
            return;
        }
        let view = &self.council_view;
        let detail = if view.running {
            match view.current.and_then(|index| view.phases.get(index)) {
                Some(phase) => format!(
                    "live · {} running · other agents wait for their turn",
                    council_role_label(&phase.role)
                ),
                None => "live · agents thinking in panes above".to_owned(),
            }
        } else if view.ok {
            "final answer · diff · report · PageUp/PageDown".to_owned()
        } else {
            "stopped · last output · report · PageUp/PageDown".to_owned()
        };
        let block = tui_theme::panel("Output", Some(&detail), false);
        let inner = block.inner(rect);
        frame.render_widget(block, rect);
        if inner.width == 0 || inner.height == 0 {
            return;
        }
        let width = usize::from(inner.width).max(1);
        let mut lines: Vec<RenderLine> = Vec::new();

        if !view.running {
            let failed = view
                .phases
                .iter()
                .rev()
                .find(|phase| phase.status == "failed");
            let cancelled = view
                .phases
                .iter()
                .rev()
                .find(|phase| phase.status == "cancelled");
            let (marker, text, color) = if view.ok {
                ("✓", "Council finished".to_owned(), ACTIVE)
            } else if let Some(phase) = failed {
                (
                    "✕",
                    format!(
                        "Council stopped during {} — failed",
                        council_role_label(&phase.role)
                    ),
                    ERROR,
                )
            } else if let Some(phase) = cancelled {
                (
                    "!",
                    format!(
                        "Council stopped during {} — cancelled; remaining phases did not run",
                        council_role_label(&phase.role)
                    ),
                    WARNING,
                )
            } else {
                ("✕", "Council finished with issues".to_owned(), ERROR)
            };
            push_render_line(
                &mut lines,
                Line::from(vec![
                    Span::styled(
                        format!(" {marker} "),
                        Style::default().fg(color).add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(text, Style::default().fg(color)),
                ]),
                None,
                width,
            );
            let plan_mode = !view
                .phases
                .iter()
                .any(|phase| phase.role == "implementer" || phase.role == "fixer")
                && view.report.contains("Plan mode");
            let note = if view.ok && plan_mode {
                "Plan mode · no files changed."
            } else if view.diff.trim().is_empty() {
                "No files changed."
            } else {
                "Changes are listed below."
            };
            push_indented_wrapped(&mut lines, "   ", note, tui_theme::muted(), width);
            lines.push(RenderLine {
                line: Line::from(""),
                action: None,
            });
        }

        let completed =
            |phase: &PhaseView| phase.status == "completed" && !phase.text.trim().is_empty();
        let final_phase = view
            .phases
            .iter()
            .rev()
            .find(|phase| {
                matches!(phase.role.as_str(), "implementer" | "fixer") && completed(phase)
            })
            .or_else(|| view.phases.iter().rev().find(|phase| completed(phase)));
        if let Some(phase) = final_phase {
            let implementation_ran = view
                .phases
                .iter()
                .any(|phase| matches!(phase.role.as_str(), "implementer" | "fixer"));
            let label = if matches!(phase.role.as_str(), "implementer" | "fixer") {
                "Final output"
            } else if view.ok && !implementation_ran {
                "Plan output"
            } else if view.running {
                "Latest output"
            } else {
                "Last completed output"
            };
            push_render_line(
                &mut lines,
                Line::from(vec![
                    Span::styled(label, tui_theme::accent_bold()),
                    Span::styled(
                        format!(" · {} · {}", council_role_label(&phase.role), phase.status),
                        tui_theme::muted(),
                    ),
                ]),
                None,
                width,
            );
            let formatted = format_council_phase_markdown(&phase.phase, &phase.text);
            push_message_render(&mut lines, &MessageRole::Assistant, &formatted, None, width);
        } else if view.running {
            push_indented_wrapped(
                &mut lines,
                "",
                "Agents are working… the final answer, diff and report will appear here.",
                tui_theme::muted(),
                width,
            );
        } else {
            let text = match view.phases.last() {
                Some(phase) => format!(
                    "No completed output. Last phase: {} · {} ({}).",
                    council_role_label(&phase.role),
                    phase.phase,
                    phase.status
                ),
                None => "No output was produced.".to_owned(),
            };
            push_indented_wrapped(&mut lines, "", &text, tui_theme::muted(), width);
        }
        if !view.running
            && let Some(last) = view
                .phases
                .last()
                .filter(|phase| matches!(phase.status.as_str(), "failed" | "cancelled"))
            && !last.text.trim().is_empty()
            && !final_phase
                .is_some_and(|phase| phase.role == last.role && phase.phase == last.phase)
        {
            push_indented_wrapped(
                &mut lines,
                "",
                &format!(
                    "{}: {}",
                    council_role_label(&last.role),
                    clean_text(last.text.trim())
                ),
                tui_theme::muted(),
                width,
            );
        }

        if !view.diff.trim().is_empty() {
            lines.push(RenderLine {
                line: Line::from(""),
                action: None,
            });
            let files = view
                .diff
                .lines()
                .filter(|line| line.starts_with("diff --git "))
                .count()
                .max(1);
            push_render_line(
                &mut lines,
                Line::from(vec![
                    Span::styled("Changes", tui_theme::accent_bold()),
                    Span::styled(
                        format!(
                            " · {files} file{} · {} diff lines",
                            if files == 1 { "" } else { "s" },
                            view.diff.lines().count()
                        ),
                        tui_theme::muted(),
                    ),
                ]),
                None,
                width,
            );
            let diff_lines: Vec<&str> = view.diff.lines().collect();
            let cap = 120usize;
            for line in &diff_lines[..diff_lines.len().min(cap)] {
                let style = if line.starts_with("diff --git ") {
                    Style::default().fg(TEXT).add_modifier(Modifier::BOLD)
                } else if line.starts_with('+') {
                    Style::default().fg(ACTIVE)
                } else if line.starts_with('-') {
                    Style::default().fg(ERROR)
                } else {
                    Style::default().fg(MUTED)
                };
                push_indented_wrapped(&mut lines, "  ", line, style, width);
            }
            if diff_lines.len() > cap {
                push_indented_wrapped(
                    &mut lines,
                    "  ",
                    &format!("… {} more diff lines", diff_lines.len() - cap),
                    tui_theme::muted(),
                    width,
                );
            }
        }

        if !view.report.is_empty() {
            lines.push(RenderLine {
                line: Line::from(""),
                action: None,
            });
            push_render_line(
                &mut lines,
                Line::from(Span::styled("Report", tui_theme::accent_bold())),
                None,
                width,
            );
            for line in view.report.lines() {
                let style = if line.starts_with("Council report") {
                    tui_theme::label()
                } else {
                    tui_theme::muted()
                };
                push_indented_wrapped(&mut lines, "  ", line, style, width);
            }
        }

        if lines.is_empty() {
            let text = if view.running {
                "Agents are working… the final answer, diff and report will appear here."
            } else {
                "No output yet."
            };
            push_indented_wrapped(&mut lines, "", text, tui_theme::muted(), width);
        }
        let max_scroll = lines.len().saturating_sub(usize::from(inner.height));
        let top = usize::from(self.council_output_scroll).min(max_scroll);
        let visible: Vec<Line<'static>> = lines
            .into_iter()
            .skip(top)
            .take(usize::from(inner.height))
            .map(|item| item.line)
            .collect();
        frame.render_widget(Paragraph::new(Text::from(visible)), inner);
    }

    fn render_arena_view(&self, frame: &mut Frame, area: Rect) {
        let [left, right] =
            Layout::horizontal([Constraint::Percentage(50), Constraint::Percentage(50)])
                .areas(area);
        let current_index = self
            .council_view
            .current
            .or_else(|| self.council_view.phases.len().checked_sub(1));
        let mut left_lines = Vec::new();
        if let Some(index) = current_index
            && let Some(phase) = self.council_view.phases.get(index)
        {
            left_lines.push(Line::from(vec![
                Span::styled(
                    format!("{} · {}", phase.role, phase.phase),
                    tui_theme::accent_bold(),
                ),
                Span::styled(
                    format!(" · {} · {}", phase.model, phase.status),
                    tui_theme::muted(),
                ),
            ]));
            if !phase.reasoning.is_empty() {
                let chars = phase.reasoning.chars().count();
                left_lines.push(Line::styled(
                    format!("▾ thinking · {chars} chars (local)"),
                    tui_theme::muted().add_modifier(Modifier::ITALIC),
                ));
            }
            let inner_width = usize::from(left.width.saturating_sub(4)).max(1);
            let mut body = Vec::new();
            if !phase.text.is_empty() {
                push_message(
                    &mut body,
                    &MessageRole::Assistant,
                    &phase.text,
                    None,
                    inner_width,
                );
            }
            for tool in phase.tools.iter().rev().take(4).rev() {
                left_lines.push(Line::styled(
                    format!("  ⚙ {} {}", tool.name, clean_text(&tool.description)),
                    tui_theme::muted(),
                ));
                let status = if tool.is_error {
                    "error"
                } else if tool.output.trim().is_empty() {
                    "running…"
                } else {
                    "ok"
                };
                left_lines.push(Line::styled(
                    format!("    ↳ {} · {status}", tool.name),
                    Style::default().fg(if tool.is_error { ERROR } else { MUTED }),
                ));
            }
            left_lines.extend(body);
        } else {
            left_lines.push(Line::styled(
                "No active Council phase. Start with /arena \"task\" or type a task in Council.",
                tui_theme::muted(),
            ));
        }
        let mut right_lines = Vec::new();
        for (index, phase) in self.council_view.phases.iter().enumerate() {
            if Some(index) == current_index {
                continue;
            }
            right_lines.push(Line::from(vec![
                Span::styled(
                    format!("{} · {}", phase.role, phase.phase),
                    tui_theme::label(),
                ),
                Span::styled(format!(" · {}", phase.status), tui_theme::muted()),
            ]));
            let preview: Vec<&str> = phase.text.lines().take(4).collect();
            for line in preview {
                right_lines.push(Line::styled(
                    format!("  {}", clean_text(line)),
                    tui_theme::muted(),
                ));
            }
            right_lines.push(Line::from(""));
        }
        if !self.council_view.diff.trim().is_empty() {
            right_lines.push(Line::styled("diff", tui_theme::label()));
            for line in self.council_view.diff.lines().take(20) {
                let color = if line.starts_with('+') {
                    ACTIVE
                } else if line.starts_with('-') {
                    ERROR
                } else {
                    MUTED
                };
                right_lines.push(Line::styled(
                    format!("  {}", clean_text(line)),
                    Style::default().fg(color),
                ));
            }
        }
        if !self.council_view.report.is_empty() {
            right_lines.push(Line::from(""));
            for line in self.council_view.report.lines() {
                right_lines.push(Line::styled(format!("  {line}"), tui_theme::muted()));
            }
        }
        let inner_left = tui_theme::inset(left, 1, 1, 1);
        self.record_view(Page::ArenaView, inner_left, 0, &left_lines);
        let left_block = tui_theme::panel(
            "Arena live",
            Some(if self.council_view.running {
                "streaming"
            } else {
                "idle"
            }),
            true,
        );
        let right_block = tui_theme::panel("Roles & timeline", Some("replies"), false);
        frame.render_widget(
            Paragraph::new(Text::from(left_lines))
                .wrap(Wrap { trim: false })
                .block(left_block),
            left,
        );
        frame.render_widget(
            Paragraph::new(Text::from(right_lines))
                .wrap(Wrap { trim: false })
                .block(right_block),
            right,
        );
    }

    fn render_help(&self, frame: &mut Frame, area: Rect) {
        let mut lines = help_lines(true);
        for span in lines.iter_mut().flat_map(|line| &mut line.spans) {
            for (action, default) in [("mode", "Shift+Tab"), ("actions", "Ctrl+O")] {
                if let Some(rest) = span.content.strip_prefix(default) {
                    span.content =
                        format!("{}{rest}", self.preferences.label(action, default)).into();
                }
            }
        }
        let shortcuts = [
            ("chat", "F1"),
            ("connections", "F2"),
            ("actions", "Ctrl+O"),
            ("mode", "Shift+Tab"),
        ];
        let bindings = shortcuts
            .into_iter()
            .map(|(action, key)| format!("{} {action}", self.preferences.label(action, key)))
            .collect::<Vec<_>>();
        lines.insert(0, Line::styled(bindings.join(" · "), tui_theme::label()));
        let longest = lines.iter().map(Line::width).max().unwrap_or(0);
        let max_width = area.width.saturating_sub(4).clamp(1, 82);
        let width = u16::try_from(longest + 4)
            .unwrap_or(u16::MAX)
            .min(max_width)
            .max(1);
        let inner_width = usize::from(width.saturating_sub(2)).max(1);
        let total_lines = Paragraph::new(Text::from(lines.clone()))
            .wrap(Wrap { trim: false })
            .line_count(u16::try_from(inner_width).unwrap_or(u16::MAX));
        let max_height = area.height.saturating_sub(2).max(1);
        let height = u16::try_from(total_lines.saturating_add(2))
            .unwrap_or(u16::MAX)
            .min(max_height)
            .max(1);
        let max_scroll =
            u16::try_from(total_lines.saturating_sub(usize::from(height.saturating_sub(2))))
                .unwrap_or(u16::MAX);
        self.help_max_scroll.set(max_scroll);
        let popup = Rect {
            x: area.x + area.width.saturating_sub(width) / 2,
            y: area.y + area.height.saturating_sub(height) / 2,
            width,
            height,
        };
        frame.render_widget(Clear, popup);
        let block = tui_theme::panel("Help", Some("↑/↓ scroll · Esc close"), true);
        self.add_hit(popup, ClickAction::CloseHelp);
        frame.render_widget(
            Paragraph::new(lines)
                .wrap(Wrap { trim: false })
                .scroll((self.help_scroll.min(max_scroll), 0))
                .block(block),
            popup,
        );
    }

    fn scroll_help(&mut self, delta: i16) {
        self.help_scroll = self
            .help_scroll
            .saturating_add_signed(delta)
            .min(self.help_max_scroll.get());
    }
}

fn push_chunk(pending: &mut Pending, chars: usize) {
    let now = Instant::now();
    pending.chunks.push_back((now, chars));
    pending.generated_chars = pending.generated_chars.saturating_add(chars as u64);
    let cutoff = now - Duration::from_millis(2500);
    while pending.chunks.len() > 2
        && pending
            .chunks
            .front()
            .is_some_and(|(time, _)| *time < cutoff)
    {
        pending.chunks.pop_front();
    }
}

fn block_expanded_in(expanded: &HashMap<CollapseKey, bool>, key: &CollapseKey) -> bool {
    expanded.get(key).copied().unwrap_or(matches!(
        key,
        CollapseKey::PendingReasoning
            | CollapseKey::CouncilReasoning(_)
            | CollapseKey::CouncilChatReasoning(_)
    ))
}

fn push_message_render(
    out: &mut Vec<RenderLine>,
    role: &MessageRole,
    text: &str,
    label: Option<&str>,
    width: usize,
) {
    let mut tmp = Vec::new();
    push_message(&mut tmp, role, text, label, width);
    for line in tmp {
        out.push(RenderLine { line, action: None });
    }
}

fn push_reasoning(out: &mut Vec<RenderLine>, reasoning: &str, width: usize) {
    let style = tui_theme::muted().add_modifier(Modifier::ITALIC);
    let cleaned = clean_text(reasoning);
    let max = width.saturating_sub(4).max(1);
    for raw in cleaned.split('\n') {
        let tokens: Vec<(char, Style)> = expand_tabs(raw).chars().map(|ch| (ch, style)).collect();
        for row in wrap_styled_chars(&tokens, max) {
            let mut spans = vec![Span::raw("    ")];
            spans.extend(row_spans(row));
            out.push(RenderLine {
                line: Line::from(spans),
                action: None,
            });
        }
    }
    out.push(RenderLine {
        line: Line::from(""),
        action: None,
    });
}

fn push_indented_wrapped(
    out: &mut Vec<RenderLine>,
    prefix: &str,
    text: &str,
    style: Style,
    width: usize,
) {
    let max = width.saturating_sub(Span::raw(prefix).width()).max(1);
    let cleaned = clean_text(text);
    for raw in cleaned.split('\n') {
        let tokens: Vec<(char, Style)> = expand_tabs(raw).chars().map(|ch| (ch, style)).collect();
        for row in wrap_styled_chars(&tokens, max) {
            let mut spans = vec![Span::raw(prefix.to_owned())];
            spans.extend(row_spans(row));
            out.push(RenderLine {
                line: Line::from(spans),
                action: None,
            });
        }
    }
}

fn truncate_to_width(text: &str, max_width: usize) -> String {
    tui_layout::truncate_display_width(text, max_width)
}

fn wrap_line_to_width(line: Line<'static>, width: usize) -> Vec<Line<'static>> {
    let width = width.max(1);
    if line.width() <= width {
        return vec![line];
    }
    let line_style = line.style;
    let tokens: Vec<(char, Style)> = line
        .spans
        .into_iter()
        .flat_map(|span| {
            let style = span.style.patch(line_style);
            span.content
                .chars()
                .map(move |ch| (ch, style))
                .collect::<Vec<_>>()
        })
        .collect();
    if tokens.is_empty() {
        return vec![Line::from(Vec::new()).style(line_style)];
    }
    wrap_styled_chars(&tokens, width)
        .into_iter()
        .map(|row| Line::from(row_spans(row)).style(line_style))
        .collect()
}

fn push_render_line(
    out: &mut Vec<RenderLine>,
    line: Line<'static>,
    action: Option<ClickAction>,
    width: usize,
) {
    let mut wrapped = wrap_line_to_width(line, width);
    if wrapped.is_empty() {
        wrapped.push(Line::from(""));
    }
    for (index, line) in wrapped.into_iter().enumerate() {
        out.push(RenderLine {
            line,
            action: if index == 0 { action.clone() } else { None },
        });
    }
}

fn fuzzy_subsequence(needle: &str, haystack: &str) -> bool {
    let mut haystack = haystack.chars();
    needle
        .chars()
        .all(|needle_char| haystack.any(|candidate| candidate == needle_char))
}

fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let shifted = days + 719_468;
    let era = if shifted >= 0 {
        shifted
    } else {
        shifted - 146_096
    } / 146_097;
    let day_of_era = shifted - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_prime + 2) / 5 + 1;
    let month = if month_prime < 10 {
        month_prime + 3
    } else {
        month_prime - 9
    };
    let year = if month <= 2 { year + 1 } else { year };
    (year, month as u32, day as u32)
}

fn format_date(timestamp: u64, now: u64) -> String {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let (year, month, day) = civil_from_days((timestamp / 86_400) as i64);
    let (current_year, _, _) = civil_from_days((now / 86_400) as i64);
    let month = MONTHS[(month.saturating_sub(1) as usize).min(11)];
    if year == current_year {
        format!("{month} {day}")
    } else {
        format!("{month} {day}, {year}")
    }
}

fn format_relative_time(timestamp: u64, now: u64) -> String {
    if timestamp == 0 {
        return "unknown".to_owned();
    }
    if timestamp > now {
        let diff = timestamp.saturating_sub(now);
        return if diff < 60 {
            "just now".to_owned()
        } else if diff < 3_600 {
            format!("in {}m", diff / 60)
        } else if diff < 86_400 {
            format!("in {}h", diff / 3_600)
        } else {
            format_date(timestamp, now)
        };
    }
    let diff = now.saturating_sub(timestamp);
    match diff {
        0..=59 => "just now".to_owned(),
        60..=3_599 => format!("{}m ago", diff / 60),
        3_600..=86_399 => format!("{}h ago", diff / 3_600),
        86_400..=172_799 => "yesterday".to_owned(),
        172_800..=2_591_999 => format!("{}d ago", diff / 86_400),
        _ => format_date(timestamp, now),
    }
}

fn pretty_home_path(path: &str) -> String {
    let Some(home) = std::env::var_os("HOME") else {
        return path.to_owned();
    };
    let home = home.to_string_lossy();
    if path == home {
        return "~".to_owned();
    }
    if let Some(rest) = path.strip_prefix(home.as_ref())
        && let Some(rest) = rest.strip_prefix('/')
    {
        return format!("~/{rest}");
    }
    path.to_owned()
}

fn push_preview_kv(lines: &mut Vec<Line<'static>>, label: &str, value: &str, width: usize) {
    const LABEL_WIDTH: usize = 10;
    let value_width = width.saturating_sub(LABEL_WIDTH + 2).max(1);
    let style = tui_theme::text();
    let cleaned = clean_text(value);
    for (line_index, raw) in cleaned.split('\n').enumerate() {
        let tokens: Vec<(char, Style)> = raw.chars().map(|ch| (ch, style)).collect();
        for (row_index, row) in wrap_styled_chars(&tokens, value_width)
            .into_iter()
            .enumerate()
        {
            let mut spans = Vec::new();
            if line_index == 0 && row_index == 0 {
                spans.push(Span::styled(
                    format!("{label:<LABEL_WIDTH$}"),
                    tui_theme::muted(),
                ));
                spans.push(Span::raw("  "));
            } else {
                spans.push(Span::raw(" ".repeat(LABEL_WIDTH + 2)));
            }
            spans.extend(row_spans(row));
            lines.push(Line::from(spans));
        }
    }
}

fn push_preview_block(
    lines: &mut Vec<Line<'static>>,
    marker: &str,
    marker_style: Style,
    text: &str,
    style: Style,
    width: usize,
) {
    let marker_width = Span::raw(marker).width();
    let body_width = width.saturating_sub(marker_width).max(1);
    let cleaned = clean_text(text);
    for (line_index, raw) in cleaned.split('\n').enumerate() {
        let tokens: Vec<(char, Style)> = raw.chars().map(|ch| (ch, style)).collect();
        for (row_index, row) in wrap_styled_chars(&tokens, body_width)
            .into_iter()
            .enumerate()
        {
            let mut spans = Vec::new();
            if line_index == 0 && row_index == 0 {
                spans.push(Span::styled(marker.to_owned(), marker_style));
            } else {
                spans.push(Span::raw(" ".repeat(marker_width)));
            }
            spans.extend(row_spans(row));
            lines.push(Line::from(spans));
        }
    }
    lines.push(Line::from(""));
}

fn push_notice_block(out: &mut Vec<RenderLine>, text: &str, width: usize) {
    let cleaned = clean_text(text);
    let raw_lines: Vec<&str> = cleaned.lines().collect();
    if raw_lines.is_empty() {
        return;
    }
    let bar_style = Style::default().fg(tui_theme::BORDER);
    if raw_lines.len() == 1 {
        let tokens: Vec<(char, Style)> = raw_lines[0]
            .chars()
            .map(|ch| (ch, tui_theme::muted()))
            .collect();
        let max = width.saturating_sub(4).max(1);
        for (index, row) in wrap_styled_chars(&tokens, max).into_iter().enumerate() {
            let mut spans = vec![Span::raw(if index == 0 { "  · " } else { "    " })];
            spans.extend(row_spans(row));
            out.push(RenderLine {
                line: Line::from(spans),
                action: None,
            });
        }
        out.push(RenderLine {
            line: Line::from(""),
            action: None,
        });
        return;
    }
    for (index, raw) in raw_lines.iter().enumerate() {
        if raw.trim().is_empty() {
            out.push(RenderLine {
                line: Line::from(""),
                action: None,
            });
            continue;
        }
        let trimmed = raw.trim_start();
        let indent = raw.len().saturating_sub(trimmed.len());
        let tokens: Vec<(char, Style)> = if index == 0 {
            raw.chars()
                .map(|ch| (ch, tui_theme::accent_bold()))
                .collect()
        } else if indent == 0 && trimmed.ends_with(':') {
            raw.chars().map(|ch| (ch, tui_theme::label())).collect()
        } else if indent == 0
            && let Some((key, value)) = trimmed.split_once(": ")
            && key.len() <= 30
            && !key.contains("  ")
        {
            let mut tokens = Vec::new();
            tokens.extend(
                key.chars()
                    .map(|ch| (ch, Style::default().fg(TEXT).add_modifier(Modifier::BOLD))),
            );
            tokens.extend(": ".chars().map(|ch| (ch, tui_theme::muted())));
            tokens.extend(value.chars().map(|ch| (ch, tui_theme::text())));
            tokens
        } else {
            parse_inline(raw)
        };
        let prefix_width = 4usize;
        let max = width.saturating_sub(prefix_width).max(1);
        for row in wrap_styled_chars(&tokens, max) {
            let mut spans = vec![
                Span::raw("  "),
                Span::styled("│", bar_style),
                Span::raw(" "),
            ];
            spans.extend(row_spans(row));
            out.push(RenderLine {
                line: Line::from(spans),
                action: None,
            });
        }
    }
    out.push(RenderLine {
        line: Line::from(""),
        action: None,
    });
}

fn tail_text_lines(text: &str, max_lines: usize) -> String {
    let lines: Vec<&str> = text.lines().collect();
    if lines.len() <= max_lines {
        return text.to_owned();
    }
    format!("…\n{}", lines[lines.len() - max_lines..].join("\n"))
}

fn council_view_from_state(state: &SessionState) -> CouncilView {
    let mut view = CouncilView {
        running: false,
        ok: true,
        ..CouncilView::default()
    };
    for entry in &state.transcript {
        match &entry.kind {
            TranscriptKind::User(text) => {
                if let Some(task) = text.strip_prefix("[arena] ") {
                    view.task = task.to_owned();
                }
            }
            TranscriptKind::Council {
                role,
                phase,
                status,
                text,
                reasoning,
                tools,
                metrics,
            } => {
                view.phases.push(PhaseView {
                    role: role.clone(),
                    phase: phase.clone(),
                    model: state.model.clone(),
                    status: status.clone(),
                    text: text.clone(),
                    reasoning: reasoning.clone(),
                    reasoning_break: false,
                    tools: tools.clone(),
                    metrics: metrics.clone(),
                    started_at: None,
                });
            }
            TranscriptKind::ToolResult {
                name,
                diff: Some(diff),
                ..
            } if name == "council_diff" => {
                if !view.diff.is_empty() {
                    view.diff.push('\n');
                }
                view.diff.push_str(diff);
            }
            _ => {}
        }
    }
    view.current = view.phases.len().checked_sub(1);
    view
}

fn council_role_label(role: &str) -> String {
    match role.to_ascii_lowercase().as_str() {
        "planner" => "Planner".to_owned(),
        "critic" => "Critic".to_owned(),
        "implementer" => "Implementer".to_owned(),
        "reviewer" => "Reviewer".to_owned(),
        "fixer" => "Fixer".to_owned(),
        other => other.to_owned(),
    }
}

fn council_status_color(status: &str) -> Color {
    match status {
        "completed" => ACTIVE,
        "running" => ACCENT,
        "failed" => ERROR,
        "cancelled" => WARNING,
        _ => MUTED,
    }
}

fn format_council_phase_markdown(phase: &str, text: &str) -> String {
    let trimmed = text.trim();
    if trimmed.starts_with('{')
        && let Ok(value) = serde_json::from_str::<serde_json::Value>(trimmed)
        && value.is_object()
    {
        let has_plan_shape = value.get("steps").is_some()
            || value.get("files_to_touch").is_some()
            || value.get("risks").is_some();
        if has_plan_shape {
            let mut out = String::new();
            let item_text = |value: &serde_json::Value| {
                value
                    .as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| value.to_string())
            };
            let steps = value
                .get("steps")
                .and_then(serde_json::Value::as_array)
                .cloned()
                .unwrap_or_default();
            if !steps.is_empty() {
                out.push_str("**Steps**\n");
                for (index, step) in steps.iter().enumerate() {
                    out.push_str(&format!("{}. {}\n", index + 1, item_text(step)));
                }
                out.push('\n');
            }
            let files = value
                .get("files_to_touch")
                .and_then(serde_json::Value::as_array)
                .cloned()
                .unwrap_or_default();
            if !files.is_empty() {
                out.push_str("**Files to touch**\n");
                for file in &files {
                    out.push_str(&format!("- `{}`\n", item_text(file)));
                }
                out.push('\n');
            }
            let risks = value
                .get("risks")
                .and_then(serde_json::Value::as_array)
                .cloned()
                .unwrap_or_default();
            if !risks.is_empty() {
                out.push_str("**Risks**\n");
                for risk in &risks {
                    out.push_str(&format!("- {}\n", item_text(risk)));
                }
            }
            if !out.trim().is_empty() {
                return out.trim_end().to_owned();
            }
        }
        let pretty = serde_json::to_string_pretty(&value).unwrap_or_else(|_| trimmed.to_owned());
        return format!("```json\n{pretty}\n```");
    }
    let _ = phase;
    text.to_owned()
}

#[allow(clippy::too_many_arguments)]
fn push_council_phase(
    out: &mut Vec<RenderLine>,
    model: Option<&str>,
    role: &str,
    phase: &str,
    status: &str,
    text: &str,
    reasoning: &str,
    tools: &[CouncilToolTrace],
    metrics: Option<&ResponseMetrics>,
    width: usize,
    expanded: &HashMap<CollapseKey, bool>,
    reasoning_key: CollapseKey,
    tools_key: CollapseKey,
    tools_default_expanded: bool,
) {
    let mut header = vec![
        Span::raw("  "),
        Span::styled("◆ ", tui_theme::accent_bold()),
        Span::styled(council_role_label(role), tui_theme::accent_bold()),
        Span::styled(format!(" · {phase}"), tui_theme::label()),
        Span::styled(
            format!(" · {status}"),
            Style::default().fg(council_status_color(status)),
        ),
    ];
    if let Some(model) = model.filter(|value| !value.trim().is_empty()) {
        header.push(Span::styled(format!(" · {model}"), tui_theme::muted()));
    }
    push_render_line(out, Line::from(header), None, width);

    if !reasoning.trim().is_empty() {
        let is_open = expanded.get(&reasoning_key).copied().unwrap_or(true);
        let chars = reasoning.chars().count();
        let header = format!(
            "{} thinking · {chars} chars (local)",
            if is_open { "▾" } else { "▸" }
        );
        out.push(RenderLine {
            line: Line::from(vec![
                Span::raw("  "),
                Span::styled(header, tui_theme::muted().add_modifier(Modifier::ITALIC)),
            ]),
            action: Some(ClickAction::Toggle(reasoning_key)),
        });
        if is_open {
            push_reasoning(out, reasoning, width);
        }
    }

    if !tools.is_empty() {
        let failed = tools.iter().filter(|tool| tool.is_error).count();
        let is_open = expanded
            .get(&tools_key)
            .copied()
            .unwrap_or(tools_default_expanded);
        let mut label = format!(
            "{} steps · {} tool call{}",
            if is_open { "▾" } else { "▸" },
            tools.len(),
            if tools.len() == 1 { "" } else { "s" }
        );
        if failed > 0 {
            label.push_str(&format!(" · {failed} failed"));
        }
        out.push(RenderLine {
            line: Line::from(vec![
                Span::raw("  "),
                Span::styled(label, tui_theme::muted()),
            ]),
            action: Some(ClickAction::Toggle(tools_key)),
        });
        if is_open {
            for tool in tools {
                let description = truncate_to_width(
                    &clean_text(&tool.description),
                    width.saturating_sub(24).max(12),
                );
                out.push(RenderLine {
                    line: Line::from(vec![
                        Span::raw("    "),
                        Span::styled("⚙ ", Style::default().fg(ACCENT)),
                        Span::styled(tool.name.clone(), tui_theme::label()),
                        Span::styled(format!(" {description}"), tui_theme::muted()),
                    ]),
                    action: None,
                });
                if tool.output.trim().is_empty() {
                    out.push(RenderLine {
                        line: Line::from(vec![
                            Span::raw("      "),
                            Span::styled("↳ running…", Style::default().fg(ACCENT)),
                        ]),
                        action: None,
                    });
                    continue;
                }
                let status = if tool.is_error { "error" } else { "ok" };
                let output_lines: Vec<&str> = tool.output.trim().lines().collect();
                let preview = output_lines.len().min(3);
                out.push(RenderLine {
                    line: Line::from(vec![
                        Span::raw("      "),
                        Span::styled("↳ ", tui_theme::muted()),
                        Span::styled(
                            format!("{} · {status}", tool.name),
                            Style::default()
                                .fg(if tool.is_error { ERROR } else { TEXT })
                                .add_modifier(Modifier::BOLD),
                        ),
                    ]),
                    action: None,
                });
                for line in &output_lines[..preview] {
                    push_indented_wrapped(out, "        ", line, tui_theme::muted(), width);
                }
                if output_lines.len() > preview {
                    push_indented_wrapped(
                        out,
                        "        ",
                        &format!("… {} more lines", output_lines.len() - preview),
                        tui_theme::muted(),
                        width,
                    );
                }
            }
            out.push(RenderLine {
                line: Line::from(""),
                action: None,
            });
        }
    }

    if !text.trim().is_empty() {
        let formatted = format_council_phase_markdown(phase, text);
        push_message_render(out, &MessageRole::Assistant, &formatted, None, width);
    }
    if status != "running"
        && let Some(metrics) = metrics
    {
        push_render_line(
            out,
            Line::from(vec![
                Span::raw("  "),
                Span::styled(metrics.tps_text(), tui_theme::muted()),
            ]),
            None,
            width,
        );
    }
    if out.last().is_some_and(|line| line.line.width() > 0) {
        out.push(RenderLine {
            line: Line::from(""),
            action: None,
        });
    }
}

fn render_chat_transcript(
    lines: &mut Vec<RenderLine>,
    entries: &[TranscriptEntry],
    width: usize,
    expanded: &HashMap<CollapseKey, bool>,
) {
    let mut start = 0;
    while start < entries.len() {
        if matches!(entries[start].kind, TranscriptKind::User(_)) {
            render_transcript_entry(lines, start, &entries[start], width, expanded);
            start += 1;
            continue;
        }
        let end = (start + 1..entries.len())
            .find(|&index| matches!(entries[index].kind, TranscriptKind::User(_)))
            .unwrap_or(entries.len());
        let (mut commands, mut edits, mut thoughts, mut errors) = (0, 0, 0, 0);
        for entry in &entries[start..end] {
            errors += usize::from(matches!(
                entry.kind,
                TranscriptKind::ToolResult { is_error: true, .. }
            ));
            if let TranscriptKind::Assistant {
                reasoning,
                tool_calls,
                ..
            } = &entry.kind
            {
                thoughts += usize::from(
                    reasoning
                        .as_ref()
                        .is_some_and(|text| !text.trim().is_empty()),
                );
                for (_, name, _) in tool_calls {
                    if matches!(
                        name.as_str(),
                        "edit_file" | "write_file" | "delete_file" | "move_file" | "apply_patch"
                    ) {
                        edits += 1;
                    } else {
                        commands += 1;
                    }
                }
            }
        }
        let key = CollapseKey::TurnActions(start);
        let open = block_expanded_in(expanded, &key);
        let has_actions = commands + edits + thoughts > 0;
        if has_actions {
            let mut summary = Vec::new();
            for (count, singular, plural) in [
                (commands, "command", "commands"),
                (edits, "edit", "edits"),
                (thoughts, "thought", "thoughts"),
                (errors, "error", "errors"),
            ] {
                if count > 0 {
                    summary.push(format!(
                        "{count} {}",
                        if count == 1 { singular } else { plural }
                    ));
                }
            }
            push_render_line(
                lines,
                Line::from(Span::styled(
                    format!("  {} {}", if open { "−" } else { "+" }, summary.join(", ")),
                    if errors > 0 {
                        Style::default().fg(ERROR)
                    } else {
                        tui_theme::muted()
                    },
                )),
                Some(ClickAction::Toggle(key)),
                width,
            );
        }
        for (index, entry) in entries.iter().enumerate().take(end).skip(start) {
            if open
                || !has_actions
                || matches!(
                    entry.kind,
                    TranscriptKind::Notice(_) | TranscriptKind::Council { .. }
                )
            {
                render_transcript_entry(lines, index, entry, width, expanded);
            } else if let TranscriptKind::Assistant {
                text,
                interrupted,
                metrics,
                ..
            } = &entry.kind
            {
                if !text.is_empty() {
                    push_message_render(lines, &MessageRole::Assistant, text, None, width);
                    if let Some(metrics) = metrics {
                        push_render_line(
                            lines,
                            Line::from(Span::styled(metrics.tps_text(), tui_theme::muted())),
                            None,
                            width,
                        );
                    }
                }
                if *interrupted {
                    push_render_line(
                        lines,
                        Line::from(Span::styled(
                            "  ■ interrupted",
                            Style::default().fg(WARNING),
                        )),
                        None,
                        width,
                    );
                }
            }
        }
        start = end;
    }
}

fn render_transcript_entry(
    lines: &mut Vec<RenderLine>,
    entry_index: usize,
    entry: &TranscriptEntry,
    width: usize,
    expanded: &HashMap<CollapseKey, bool>,
) {
    match &entry.kind {
        TranscriptKind::User(text) => {
            push_message_render(lines, &MessageRole::User, text, None, width);
        }
        TranscriptKind::Assistant {
            text,
            reasoning,
            tool_calls,
            interrupted,
            metrics,
        } => {
            if let Some(reasoning) = reasoning.as_ref().filter(|value| !value.trim().is_empty()) {
                let key = CollapseKey::AssistantReasoning(entry_index);
                let is_expanded = block_expanded_in(expanded, &key);
                let chars = reasoning.chars().count();
                let header = format!(
                    "{} thinking · {chars} chars (local)",
                    if is_expanded { "▾" } else { "▸" }
                );
                lines.push(RenderLine {
                    line: Line::from(vec![
                        Span::raw("  "),
                        Span::styled(header, tui_theme::muted().add_modifier(Modifier::ITALIC)),
                    ]),
                    action: Some(ClickAction::Toggle(key)),
                });
                if is_expanded {
                    push_reasoning(lines, reasoning, width);
                }
            }
            if !text.is_empty() {
                push_message_render(lines, &MessageRole::Assistant, text, None, width);
            }
            if *interrupted {
                lines.push(RenderLine {
                    line: Line::from(vec![
                        Span::raw("  "),
                        Span::styled("■ interrupted", Style::default().fg(WARNING)),
                    ]),
                    action: None,
                });
            }
            for (call_index, (_id, name, input)) in tool_calls.iter().enumerate() {
                let key = CollapseKey::AssistantTool(entry_index, call_index);
                let is_expanded = block_expanded_in(expanded, &key);
                let arrow = if is_expanded { "▾" } else { "▸" };
                let description = match name.as_str() {
                    "read_file" if input["page"].is_u64() => format!(
                        "{} · page {}",
                        crate::tools::description_for(name, input),
                        input["page"]
                    ),
                    "lsp" => format!(
                        "{} {}",
                        input["action"].as_str().unwrap_or("?"),
                        input["path"].as_str().unwrap_or("?")
                    ),
                    _ => crate::tools::description_for(name, input),
                };
                let description = clean_text(&description).replace('\n', " ");
                let prefix = format!("  {arrow} ⚙ {name} ");
                let budget = width.saturating_sub(Span::raw(prefix).width());
                let summary = if name == "read_file" {
                    tui_layout::tail(&description, budget)
                } else {
                    truncate_to_width(&description, budget)
                };
                lines.push(RenderLine {
                    line: Line::from(vec![
                        Span::styled(format!("  {arrow} "), tui_theme::muted()),
                        Span::styled("⚙ ", Style::default().fg(ACCENT)),
                        Span::styled(name.clone(), tui_theme::label()),
                        Span::styled(format!(" {summary}"), tui_theme::muted()),
                    ]),
                    action: Some(ClickAction::Toggle(key.clone())),
                });
                if is_expanded {
                    let pretty =
                        serde_json::to_string_pretty(input).unwrap_or_else(|_| input.to_string());
                    for line in pretty.lines() {
                        push_indented_wrapped(lines, "      ", line, tui_theme::muted(), width);
                    }
                }
            }
            if tool_calls.is_empty()
                && let Some(metrics) = metrics
            {
                push_render_line(
                    lines,
                    Line::from(vec![
                        Span::raw("  "),
                        Span::styled(metrics.tps_text(), tui_theme::muted()),
                    ]),
                    None,
                    width,
                );
            }
        }
        TranscriptKind::ToolResult {
            id: _,
            name: _,
            output,
            is_error,
            diff,
            duration_ms,
        } => {
            let key = CollapseKey::ToolResult(entry_index);
            let is_expanded = block_expanded_in(expanded, &key);
            let arrow = if is_expanded { "▾" } else { "▸" };
            let color = if *is_error { ERROR } else { MUTED };
            let status = if *is_error { "error" } else { "ok" };
            let exit = output.lines().rev().find_map(|line| {
                line.strip_prefix("[exit code ")
                    .and_then(|code| code.strip_suffix(']'))
                    .and_then(|code| code.parse::<i32>().ok())
            });
            let status = exit.map_or_else(
                || status.to_owned(),
                |code| format!("{status} · exit {code}"),
            );
            let status = duration_ms.map_or(status.clone(), |ms| {
                format!("{status} · {:.1}s incl. approval", ms as f64 / 1000.0)
            });
            push_render_line(
                lines,
                Line::from(vec![
                    Span::styled(format!("  {arrow} "), tui_theme::muted()),
                    Span::styled(
                        "↳ result".to_owned(),
                        Style::default()
                            .fg(if *is_error { ERROR } else { TEXT })
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(format!(" · {status}"), Style::default().fg(color)),
                ]),
                Some(ClickAction::Toggle(key)),
                width,
            );
            if *is_error
                && !is_expanded
                && let Some(first) = output.trim().lines().next()
            {
                push_render_line(
                    lines,
                    Line::styled(
                        format!(
                            "    {}",
                            truncate_to_width(&clean_text(first), width.saturating_sub(4))
                        ),
                        Style::default().fg(ERROR),
                    ),
                    None,
                    width,
                );
            }
            if is_expanded {
                let trimmed = output.trim();
                let all_lines: Vec<&str> = trimmed.lines().collect();
                let full_key = CollapseKey::FullOutput(entry_index);
                let full = block_expanded_in(expanded, &full_key);
                let preview_len = if full {
                    all_lines.len()
                } else {
                    all_lines.len().min(12)
                };
                if all_lines.is_empty() {
                    push_indented_wrapped(lines, "    ", "(empty)", tui_theme::muted(), width);
                }
                for line in &all_lines[..preview_len] {
                    push_indented_wrapped(lines, "    ", line, tui_theme::muted(), width);
                }
                if all_lines.len() > 12 {
                    let label = if full {
                        "    ▴ Show less".into()
                    } else {
                        format!("    ▸ {} more lines", all_lines.len() - preview_len)
                    };
                    push_render_line(
                        lines,
                        Line::styled(label, tui_theme::accent_bold()),
                        Some(ClickAction::Toggle(full_key)),
                        width,
                    );
                }
                if let Some(diff) = diff {
                    for line in diff.lines() {
                        let color = if line.starts_with('+') {
                            ACTIVE
                        } else if line.starts_with('-') {
                            ERROR
                        } else {
                            MUTED
                        };
                        push_indented_wrapped(
                            lines,
                            "    ",
                            line,
                            Style::default().fg(color),
                            width,
                        );
                    }
                }
            }
            lines.push(RenderLine {
                line: Line::from(""),
                action: None,
            });
        }
        TranscriptKind::Council {
            role,
            phase,
            status,
            text,
            reasoning,
            tools,
            metrics,
        } => {
            push_council_phase(
                lines,
                None,
                role,
                phase,
                status,
                text,
                reasoning,
                tools,
                metrics.as_ref(),
                width,
                expanded,
                CollapseKey::CouncilChatReasoning(entry_index),
                CollapseKey::CouncilChatTools(entry_index),
                false,
            );
        }
        TranscriptKind::Notice(text) => {
            if text.is_empty() {
                lines.push(RenderLine {
                    line: Line::from(""),
                    action: None,
                });
            } else {
                push_notice_block(lines, text, width);
            }
        }
    }
}

fn line_plain(line: &Line<'static>) -> String {
    line.spans
        .iter()
        .map(|span| span.content.as_ref())
        .collect::<String>()
}

fn visual_column_to_char(line: &str, target: usize) -> usize {
    let mut visual = 0usize;
    let mut index = 0;
    for ch in graphemes(line) {
        let width = Span::raw(ch).width();
        if target < visual.saturating_add(width) {
            return index;
        }
        visual = visual.saturating_add(width);
        index += ch.chars().count();
    }
    index
}

fn extract_screen_lines(buffer: &Buffer, area: Rect) -> Vec<String> {
    let mut lines = Vec::with_capacity(usize::from(area.height));
    for y in area.top()..area.bottom() {
        let mut line = String::new();
        let mut x = area.left();
        while x < area.right() {
            let Some(cell) = buffer.cell((x, y)) else {
                break;
            };
            let symbol = cell.symbol();
            let width = Span::raw(symbol).width().max(1);
            line.push_str(symbol);
            x = x.saturating_add(u16::try_from(width).unwrap_or(1).max(1));
        }
        lines.push(line.trim_end().to_owned());
    }
    lines
}

fn apply_selection_to_buffer(
    buffer: &mut Buffer,
    area: Rect,
    lines: &[String],
    selection: &Selection,
) {
    let (mut start, mut end) = (selection.anchor, selection.end);
    if start > end {
        std::mem::swap(&mut start, &mut end);
    }
    if start == end || lines.is_empty() {
        return;
    }
    let last_line = lines.len().saturating_sub(1);
    start.0 = start.0.min(last_line);
    end.0 = end.0.min(last_line);
    let highlight = Style::default()
        .bg(Color::Rgb(64, 76, 104))
        .fg(tui_theme::TEXT);
    for (line_index, line) in lines
        .iter()
        .enumerate()
        .take(end.0.saturating_add(1))
        .skip(start.0)
    {
        let Ok(line_offset) = u16::try_from(line_index) else {
            break;
        };
        let y = area.y.saturating_add(line_offset);
        if y >= area.bottom() {
            break;
        }
        let chars: Vec<char> = line.chars().collect();
        let from = if line_index == start.0 {
            start.1.min(chars.len())
        } else {
            0
        };
        let to = if line_index == end.0 {
            end.1.min(chars.len())
        } else {
            chars.len()
        };
        let mut visual = 0usize;
        let mut index = 0;
        for ch in graphemes(line) {
            let width = Span::raw(ch).width();
            let selected = index >= from && index < to;
            index += ch.chars().count();
            if selected {
                let start_x = area
                    .x
                    .saturating_add(u16::try_from(visual).unwrap_or(u16::MAX));
                let end_x = area
                    .x
                    .saturating_add(u16::try_from(visual.saturating_add(width)).unwrap_or(u16::MAX))
                    .min(area.right());
                for x in start_x..end_x {
                    if let Some(cell) = buffer.cell_mut((x, y)) {
                        let style = cell.style().patch(highlight);
                        cell.set_style(style);
                    }
                }
            }
            visual = visual.saturating_add(width);
            if visual >= usize::from(area.width) {
                break;
            }
        }
    }
}

fn is_word_char(ch: char) -> bool {
    ch.is_alphanumeric() || matches!(ch, '_' | '-' | '.' | '/' | ':')
}

fn base64_encode(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 63) as usize] as char);
        out.push(TABLE[((triple >> 12) & 63) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((triple >> 6) & 63) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(triple & 63) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

pub(crate) fn write_osc52(text: &str) -> bool {
    if cfg!(test) {
        return false;
    }
    let encoded = base64_encode(text.as_bytes());
    let sequence = format!("\x1b]52;c;{encoded}\x07");
    let mut stdout = io::stdout();
    stdout
        .write_all(sequence.as_bytes())
        .and_then(|()| stdout.flush())
        .is_ok()
}

pub(crate) fn osc52_likely_supported() -> bool {
    if std::env::var_os("TMUX").is_some() || std::env::var_os("SSH_CONNECTION").is_some() {
        return true;
    }
    let term = std::env::var("TERM").unwrap_or_default().to_lowercase();
    [
        "kitty",
        "wezterm",
        "foot",
        "alacritty",
        "ghostty",
        "screen",
        "xterm",
    ]
    .iter()
    .any(|name| term.contains(name))
}

pub(crate) fn copy_external(text: &str) -> bool {
    if cfg!(test) {
        return false;
    }
    use std::process::{Command, Stdio};
    let mut candidates: Vec<(&str, Vec<&str>)> = Vec::new();
    if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        candidates.push(("wl-copy", vec![]));
    }
    if std::env::var_os("DISPLAY").is_some() {
        candidates.push(("xclip", vec!["-selection", "clipboard"]));
        candidates.push(("xsel", vec!["--clipboard", "--input"]));
    }
    #[cfg(target_os = "macos")]
    candidates.push(("pbcopy", vec![]));
    for (program, args) in candidates {
        let Ok(mut child) = Command::new(program)
            .args(&args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        else {
            continue;
        };
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(text.as_bytes());
        }
        if child.wait().is_ok_and(|status| status.success()) {
            return true;
        }
    }
    false
}

async fn read_clipboard() -> Option<String> {
    let mut candidates: Vec<(&str, &[&str])> = Vec::new();
    if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        candidates.push(("wl-paste", &["--type", "text"]));
    }
    if std::env::var_os("DISPLAY").is_some() {
        candidates.push(("xclip", &["-selection", "clipboard", "-o"]));
        candidates.push(("xsel", &["--clipboard", "--output"]));
    }
    #[cfg(target_os = "macos")]
    candidates.push(("pbpaste", &[]));

    let bytes = read_clipboard_candidates(&candidates, INPUT_LIMIT).await?;
    String::from_utf8(bytes).ok()
}

async fn read_clipboard_image() -> Option<Vec<u8>> {
    let mut candidates: Vec<(&str, &[&str])> = Vec::new();
    if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        candidates.push(("wl-paste", &["--type", "image/png"]));
    }
    if std::env::var_os("DISPLAY").is_some() {
        candidates.push((
            "xclip",
            &["-selection", "clipboard", "-o", "-t", "image/png"],
        ));
    }
    let bytes = read_clipboard_candidates(&candidates, 10 * 1024 * 1024).await?;
    bytes.starts_with(b"\x89PNG\r\n\x1a\n").then_some(bytes)
}

async fn read_clipboard_candidates(
    candidates: &[(&str, &[&str])],
    limit: usize,
) -> Option<Vec<u8>> {
    use std::process::Stdio;
    use tokio::io::AsyncReadExt;
    for (program, args) in candidates {
        let Ok(mut child) = tokio::process::Command::new(program)
            .args(*args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
        else {
            continue;
        };
        let Some(stdout) = child.stdout.take() else {
            continue;
        };
        let result = tokio::time::timeout(Duration::from_secs(2), async {
            let mut bytes = Vec::new();
            stdout
                .take((limit + 1) as u64)
                .read_to_end(&mut bytes)
                .await
                .ok()?;
            let status = child.wait().await.ok()?;
            (status.success() && bytes.len() <= limit).then_some(bytes)
        })
        .await;
        if let Ok(Some(bytes)) = result {
            return Some(bytes);
        }
    }
    None
}

fn save_clipboard_image(bytes: &[u8]) -> io::Result<std::path::PathBuf> {
    use std::os::unix::fs::OpenOptionsExt;
    use std::time::{SystemTime, UNIX_EPOCH};
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let path = std::env::temp_dir().join(format!(
        "accordcode-image-{}-{nonce}.png",
        std::process::id()
    ));
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)?;
    if let Err(error) = file.write_all(bytes) {
        let _ = std::fs::remove_file(&path);
        return Err(error);
    }
    Ok(path)
}

async fn choose_image() -> std::result::Result<Option<std::path::PathBuf>, &'static str> {
    let output = tokio::process::Command::new("zenity")
        .args(["--file-selection", "--title=Choose an image", "--file-filter=Images | *.png *.jpg *.jpeg *.gif *.webp *.PNG *.JPG *.JPEG *.GIF *.WEBP"])
        .kill_on_drop(true)
        .output().await.map_err(|_| "Image picker unavailable (install zenity)")?;
    if !output.status.success() {
        return Ok(None);
    }
    let selected = String::from_utf8(output.stdout).map_err(|_| "Invalid image path")?;
    let path = std::fs::canonicalize(selected.trim_end_matches(['\r', '\n']))
        .map_err(|_| "Cannot open image")?;
    if path.to_str().is_none_or(|value| value.contains(']')) {
        return Err("Image path contains unsupported characters");
    }
    Ok(Some(path))
}

/// Calculated, not billed; only complete, explicitly recorded rates may
/// contribute to a displayed session total. Missing values remain unknown.
fn calculated_total(metrics: &[ResponseMetrics]) -> Option<f64> {
    if metrics.is_empty() {
        return None;
    }
    metrics.iter().try_fold(0.0, |sum, m| {
        // Legacy estimated costs are intentionally ignored by calculated_cost.
        let total = sum + m.calculated_cost()?;
        total.is_finite().then_some(total)
    })
}

fn footer_cost(
    profile: &ConnectionProfile,
    metrics: &[ResponseMetrics],
    _prices: &std::collections::BTreeMap<String, crate::config::Price>,
) -> Option<String> {
    let model = profile.model_ids.first()?;
    let metadata = profile
        .model_cache
        .as_ref()?
        .models
        .iter()
        .find(|item| &item.id == model)?;
    if ![metadata.price_in?, metadata.price_out?]
        .iter()
        .all(|price| price.is_finite() && *price >= 0.0)
        || metrics.is_empty()
        || metrics.iter().any(|metric| &metric.model != model)
    {
        return None;
    }
    calculated_total(metrics)
        .map(|total| format!("calc {}", crate::pricing::format_calculated_usd(total)))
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
        let mut previous = 0;
        for range in &layout.attachment_ranges[index] {
            spans.push(Span::styled(
                line[previous..range.start].to_owned(),
                tui_theme::text(),
            ));
            spans.push(Span::styled(
                line[range.clone()].to_owned(),
                Style::default().fg(Color::Rgb(255, 153, 85)),
            ));
            previous = range.end;
        }
        spans.push(Span::styled(line[previous..].to_owned(), tui_theme::text()));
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

fn split_command_args(args: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    for ch in args.chars() {
        match ch {
            '"' | '\'' => {
                if quote == Some(ch) {
                    quote = None;
                } else if quote.is_none() {
                    quote = Some(ch);
                } else {
                    current.push(ch);
                }
            }
            ch if ch.is_whitespace() && quote.is_none() => {
                if !current.is_empty() {
                    tokens.push(std::mem::take(&mut current));
                }
            }
            ch => current.push(ch),
        }
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    tokens
}

fn parse_arena_args(args: &str) -> Result<(String, Option<String>, bool)> {
    let tokens = split_command_args(args);
    let mut budget = None;
    let mut no_review = false;
    let mut task_parts = Vec::new();
    let mut index = 0;
    while index < tokens.len() {
        let token = &tokens[index];
        match token.as_str() {
            "--no-review" => no_review = true,
            "--budget" => {
                index += 1;
                let value = tokens.get(index).ok_or_else(|| {
                    AccordError::invalid("--budget requires a token count or $amount")
                })?;
                budget = Some(value.clone());
            }
            _ if token.starts_with("--budget=") => {
                budget = Some(token["--budget=".len()..].to_owned());
            }
            _ => task_parts.push(token.clone()),
        }
        index += 1;
    }
    Ok((task_parts.join(" "), budget, no_review))
}

fn input_history_from_session(state: &SessionState) -> Vec<String> {
    let mut history: Vec<String> = state
        .transcript
        .iter()
        .rev()
        .filter_map(|entry| {
            if let TranscriptKind::User(text) = &entry.kind {
                Some(text.clone())
            } else {
                None
            }
        })
        .take(MAX_INPUT_HISTORY)
        .collect();
    history.reverse();
    history.dedup();
    history
}

fn read_memory(path: &Path) -> Result<String> {
    match std::fs::read_to_string(path) {
        Ok(content) => Ok(content),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(error) => Err(AccordError::invalid(format!("Cannot read memory: {error}"))),
    }
}

fn chat_palette_matches(text: &str) -> Vec<(&'static str, &'static str)> {
    if !text.starts_with('/') || text.chars().any(char::is_whitespace) {
        return Vec::new();
    }
    commands::palette_matches(text)
}

fn help_lines(full: bool) -> Vec<Line<'static>> {
    let sections: &[(&str, &[&str])] = if full {
        &[
            ("Navigate", &["/chat · /connections · Ctrl+C Quit"]),
            ("Modes", &["Shift+Tab Cycle auto · write · plan"]),
            (
                "Chat",
                &[
                    "Enter Send · Shift+Enter or Ctrl+J New line · Esc Stop · Ctrl+L Clear",
                    "Queue: click to edit · [×] remove · Enter resume",
                    "Ctrl+O Expand or collapse the latest actions",
                    "↑/↓ History · PgUp/PgDn Scroll · ←/→ Edit",
                    "Ctrl+Shift+V Paste text/image · Ctrl+G Choose image",
                ],
            ),
            (
                "Sessions",
                &[
                    "/sessions opens the session picker",
                    "/sessions archive [id] · archived · restore <id>",
                    "/sessions delete <id> [--confirm]   permanent deletion",
                    "/sessions export <id|.> <path>   text only",
                    "Type to search · ↑/↓ select · Enter resume · Esc cancel",
                ],
            ),
            (
                "Models",
                &[
                    "/model opens the searchable model picker",
                    "Type to filter · ↑/↓ select · Enter use · Esc close",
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
                "Commands",
                &[
                    "/help /init /memory /plan /diff",
                    "/permissions /model /agents /todo /context /compact /cost",
                    "/sessions /resume /rewind /fork /export /clear /hooks",
                    "/config /status /doctor /chat /connections /exit",
                ],
            ),
        ]
    } else {
        &[
            ("Navigate", &["/chat · /connections · Ctrl+C Quit"]),
            ("Modes", &["Shift+Tab Cycle auto · write · plan"]),
            (
                "Chat",
                &["Enter Send · Ctrl+J Newline · Esc Stop · Drag selects any text"],
            ),
            ("Sessions", &["/sessions or /resume opens the picker"]),
            ("Models", &["/model opens the searchable model picker"]),
            (
                "Connections",
                &["Enter Use · A Add · E Edit · M Model · D Delete"],
            ),
            (
                "Commands",
                &[
                    "/help /init /memory /plan /diff",
                    "/permissions /model /agents /todo /context /compact /cost",
                    "/sessions /resume /rewind /fork /export /clear /hooks",
                    "/config /status /doctor /chat /connections /exit",
                ],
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

fn attachment_tokens(text: &str, count: &mut usize) -> Vec<(char, Style)> {
    let mut tokens = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find("[image:") {
        let Some(end) = rest[start..].find(']') else {
            break;
        };
        tokens.extend(rest[..start].chars().map(|ch| (ch, tui_theme::text())));
        *count += 1;
        let path = &rest[start + 7..start + end];
        let extension = std::path::Path::new(path)
            .extension()
            .and_then(|ext| ext.to_str())
            .unwrap_or("png");
        let label = format!("@image{count}.{extension}");
        tokens.extend(
            label
                .chars()
                .map(|ch| (ch, Style::default().fg(Color::Rgb(255, 166, 77)))),
        );
        rest = &rest[start + end + 1..];
    }
    tokens.extend(rest.chars().map(|ch| (ch, tui_theme::text())));
    tokens
}

fn push_message(
    lines: &mut Vec<Line<'static>>,
    role: &MessageRole,
    text: &str,
    pending_label: Option<&str>,
    width: usize,
) {
    let is_user = *role == MessageRole::User;
    let user_base = Style::default().bg(tui_theme::USER_BG);
    let (marker, style) = match role {
        MessageRole::User => (
            "❯",
            tui_theme::accent_bold().patch(Style::default().bg(tui_theme::USER_BG)),
        ),
        MessageRole::Assistant => (
            "⏺",
            Style::default().fg(ACTIVE).add_modifier(Modifier::BOLD),
        ),
    };
    if let Some(pending_label) = pending_label {
        lines.push(Line::from(vec![
            Span::raw("  "),
            Span::styled(
                pending_label.to_owned(),
                Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
            ),
        ]));
        lines.push(Line::from(""));
    }
    let cleaned = clean_text(text);
    let prefix_width = 3usize;
    let body_width = width.saturating_sub(prefix_width).max(1);
    let mut in_code = false;
    let mut first_row = true;
    let mut attachment_count = 0;
    for raw in cleaned.split('\n') {
        let expanded = expand_tabs(raw);
        let trimmed = expanded.trim_start();
        if trimmed.starts_with("```") {
            in_code = !in_code;
            continue;
        }
        let mut code_line = false;
        let tokens: Vec<(char, Style)> = if is_user {
            attachment_tokens(&expanded, &mut attachment_count)
        } else if in_code {
            code_line = true;
            expanded
                .chars()
                .map(|ch| (ch, tui_theme::code_block()))
                .collect()
        } else {
            let indent = &expanded[..expanded.len().saturating_sub(trimmed.len())];
            let heading = if trimmed.starts_with('#') {
                let count = trimmed.chars().take_while(|ch| *ch == '#').count();
                if count <= 6 && trimmed.chars().nth(count) == Some(' ') {
                    Some(trimmed[count..].trim_start().to_owned())
                } else {
                    None
                }
            } else {
                None
            };
            if let Some(heading) = heading {
                heading
                    .chars()
                    .map(|ch| (ch, tui_theme::accent_bold()))
                    .collect()
            } else if let Some(rest) = trimmed
                .strip_prefix("- ")
                .or_else(|| trimmed.strip_prefix("* "))
                .or_else(|| trimmed.strip_prefix("• "))
            {
                let mut tokens: Vec<(char, Style)> =
                    indent.chars().map(|ch| (ch, tui_theme::text())).collect();
                tokens.push(('•', tui_theme::accent_bold()));
                tokens.push((' ', tui_theme::text()));
                tokens.extend(parse_inline(rest));
                tokens
            } else if let Some(rest) = trimmed.strip_prefix("> ") {
                let mut tokens: Vec<(char, Style)> =
                    indent.chars().map(|ch| (ch, tui_theme::muted())).collect();
                tokens.push(('│', Style::default().fg(tui_theme::BORDER)));
                tokens.push((' ', tui_theme::text()));
                tokens.extend(parse_inline(rest).into_iter().map(|(ch, style)| {
                    (
                        ch,
                        style.fg(tui_theme::MUTED).add_modifier(Modifier::ITALIC),
                    )
                }));
                tokens
            } else if matches!(trimmed, "---" | "***" | "___") {
                "─"
                    .repeat(body_width)
                    .chars()
                    .map(|ch| (ch, Style::default().fg(tui_theme::BORDER)))
                    .collect()
            } else {
                parse_inline(&expanded)
            }
        };
        for row in wrap_styled_chars(&tokens, body_width) {
            let mut spans = Vec::new();
            if first_row {
                spans.push(Span::styled(format!(" {marker} "), style));
                first_row = false;
            } else if is_user {
                spans.push(Span::styled("   ", user_base));
            } else {
                spans.push(Span::raw("   "));
            }
            let used = row.iter().map(|(ch, _)| display_width(*ch)).sum::<usize>();
            if is_user {
                spans.extend(row_spans(row).into_iter().map(|span| {
                    let style = span.style.bg(tui_theme::USER_BG);
                    Span::styled(span.content, style)
                }));
                spans.push(Span::styled(
                    " ".repeat(width.saturating_sub(prefix_width + used)),
                    user_base,
                ));
                lines.push(Line::from(spans).style(user_base));
            } else {
                spans.extend(row_spans(row));
                if code_line {
                    spans.push(Span::styled(
                        " ".repeat(body_width.saturating_sub(used)),
                        tui_theme::code_block(),
                    ));
                }
                lines.push(Line::from(spans));
            }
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
    let mut bold = false;
    let mut tokens = Vec::new();
    let mut chars = line.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '`' {
            inline = !inline;
            continue;
        }
        if ch == '*' && chars.peek() == Some(&'*') {
            chars.next();
            bold = !bold;
            continue;
        }
        let mut style = if inline {
            tui_theme::inline_code()
        } else {
            tui_theme::text()
        };
        if bold {
            style = style.add_modifier(Modifier::BOLD);
        }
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
    let text: String = tokens.iter().map(|t| t.0).collect();
    let mut rest_tokens = tokens;
    for ch in graphemes(&text) {
        let (cluster, tail) = rest_tokens.split_at(ch.chars().count());
        rest_tokens = tail;
        let char_width = Span::raw(ch).width();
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
            current_width = Span::raw(current.iter().map(|t| t.0).collect::<String>()).width();
            last_space = current.iter().rposition(|(ch, _)| *ch == ' ');
        }
        if ch == " " && current.is_empty() && !rows.is_empty() {
            continue;
        }
        if ch == " " {
            last_space = Some(current.len());
        }
        current_width += char_width;
        current.extend_from_slice(cluster);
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

fn terminal_error(_: io::Error) -> AccordError {
    AccordError::invalid("Cannot operate the terminal")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn graphemes_preserve_mouse_and_wrap_positions() {
        assert_eq!(visual_column_to_char("я👩‍💻X", 3), 4);
        let rows = wrap_line_to_width(Line::from("я👩‍💻X"), 3);
        assert_eq!(rows[0].to_string(), "я👩‍💻");
        assert_eq!(truncate_to_width("я👩‍💻XYZ", 4), "я👩‍💻…");
    }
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
        assert!(chat_palette_matches("/").len() < commands::COMMANDS.len());
        let names: Vec<_> = chat_palette_matches("/c")
            .into_iter()
            .map(|(command, _)| command)
            .collect();
        for expected in [
            #[cfg(feature = "council")]
            "/council",
            "/context",
            "/compact",
            "/cost",
            "/clear",
            "/config",
            "/connections",
        ] {
            assert!(names.contains(&expected), "missing {expected} in {names:?}");
        }
        assert!(!names.contains(&"/chat"));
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
            AccessMode::Auto,
            AccessMode::Write,
            AccessMode::Plan,
            AccessMode::Auto,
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
        let write_prompt = AccessMode::Write.system_prompt("/tmp").unwrap();
        assert!(write_prompt.contains("edit_file"));
        assert!(write_prompt.contains("bash"));
        let write_tools = AccessMode::Write.allowed_tools().unwrap();
        assert!(write_tools.contains(&"edit_file".to_owned()));
        assert!(write_tools.contains(&"bash".to_owned()));
        assert!(AccessMode::Auto.allowed_tools().is_none());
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
    fn user_messages_render_full_width_background() {
        let mut lines = Vec::new();
        push_message(&mut lines, &MessageRole::User, "hi", None, 20);
        assert_eq!(lines[0].width(), 20);
        assert_eq!(lines[0].style.bg, Some(tui_theme::USER_BG));
        assert_eq!(
            lines[0].spans.last().unwrap().style.bg,
            Some(tui_theme::USER_BG)
        );
        let mut wrapped = Vec::new();
        push_message(
            &mut wrapped,
            &MessageRole::User,
            "a much longer user message that wraps",
            None,
            20,
        );
        for line in wrapped.iter().filter(|line| line.width() > 0) {
            assert_eq!(line.width(), 20);
            assert_eq!(line.style.bg, Some(tui_theme::USER_BG));
        }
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

    #[tokio::test]
    async fn session_browser_archive_restore_controls() {
        let mut app = test_app().await;
        app.session
            .append(&SessionEvent::UserMessage {
                turn: 1,
                text: "session for archive".into(),
                timestamp: 1,
            })
            .unwrap();
        app.open_sessions().unwrap();
        app.refresh_sessions(false).unwrap();
        let Some(id) = app
            .session_browser
            .selected_meta()
            .map(|meta| meta.id.clone())
        else {
            panic!("dummy session expected");
        };
        app.handle_click(ClickAction::SessionArchive);
        assert!(!app.session_browser.all.iter().any(|meta| meta.id == id));
        app.handle_click(ClickAction::SessionsArchived);
        assert!(app.session_browser.archived);
        let position = app
            .session_browser
            .filtered
            .iter()
            .position(|index| app.session_browser.all[*index].id == id)
            .unwrap();
        app.session_browser.selected = position;
        app.sessions_key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::CONTROL))
            .unwrap();
        assert!(!app.session_browser.all.iter().any(|meta| meta.id == id));
        app.sessions_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE))
            .unwrap();
        assert!(!app.session_browser.archived);
        assert!(app.session_browser.all.iter().any(|meta| meta.id == id));
        app.sessions_key(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL))
            .unwrap();
    }

    #[tokio::test]
    async fn copy_command_reports_absent_reply_and_appears_in_palette() {
        let mut app = test_app().await;
        let error = app.execute_chat_command_args("/copy", "").unwrap_err();
        assert!(error.to_string().contains("No assistant reply"));
        assert!(
            commands::palette_matches("/copy")
                .iter()
                .any(|entry| entry.0 == "/copy")
        );
    }

    #[tokio::test]
    async fn diff_panel_selects_files_with_keyboard() {
        let mut app = test_app().await;
        app.diff_panel = true;
        app.diff_files = vec!["one.txt".into(), "two.txt".into()];
        app.chat_key(KeyEvent::new(KeyCode::Down, KeyModifiers::ALT))
            .unwrap();
        assert_eq!(app.diff_selected, 1);
        app.handle_click(ClickAction::DiffFile(0));
        assert_eq!(app.diff_selected, 0);
    }

    async fn test_app() -> App {
        use std::os::unix::fs::DirBuilderExt;
        let directory = std::env::temp_dir().join(format!(
            "accordcode-tui-events-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&directory)
            .unwrap();
        let store = Arc::new(Store::open(&directory, SecretToolStore::default()).unwrap());
        let transport = Arc::new(HttpModelTransport::new(Arc::clone(&store)).unwrap());
        let config_store = Arc::new(ConfigStore::open(&directory).unwrap());
        let config = config_store.load().unwrap();
        let session_store = SessionStore::open(&directory).unwrap();
        let session_id = new_session_id();
        let session = Arc::new(
            session_store
                .create(&session_id, &directory.to_string_lossy(), "", "")
                .unwrap(),
        );
        let session_state = SessionState::new(session_id);
        App {
            preferences: tui_theme::Preferences::default(),
            page: Page::Chat,
            settings: Settings::new(),
            store,
            transport,
            council_input: Editor::new(),
            input: Editor::new(),
            input_history: Vec::new(),
            history_index: None,
            history_draft: String::new(),
            command_index: 0,
            skill_choices: RefCell::default(),
            help_open: false,
            help_scroll: 0,
            help_max_scroll: Cell::new(0),
            quit_requested: false,
            history: Vec::new(),
            profile: None,
            pending: None,
            queued_messages: VecDeque::new(),
            permission_prompt: None,
            scroll: 0,
            notice: None,
            anim_poll: Instant::now(),
            cwd: directory.to_string_lossy().to_string(),
            mode: AccessMode::Auto,
            session_store,
            session,
            session_state,
            config_store,
            config,
            todos: Arc::new(Mutex::new(Vec::new())),
            budget: Arc::new(Mutex::new(Budget::empty())),
            turn: 0,
            refresh_rx: None,
            council_run: None,
            council_view: CouncilView::default(),
            council_output_scroll: 0,
            council_workspace: Cell::new(false),
            refresh_tx: None,
            diff_panel: false,
            diff_text: String::new(),
            diff_files: Vec::new(),
            diff_selected: 0,
            diff_selected_path: None,
            memory_editor: None,
            compact_rx: None,
            doctor_rx: None,
            plugins_rx: None,
            selection: None,
            dragging: false,
            last_click: None,
            select_view: RefCell::new(SelectView::default()),
            clipboard_local: String::new(),
            expanded: RefCell::new(HashMap::new()),
            hit_regions: RefCell::new(Vec::new()),
            permission_focus: 0,
            trust_prompt: false,
            trust_focus: 0,
            startup_action: None,
            model_picker: None,
            session_browser: SessionBrowser::default(),
            sessions_sidebar: false,
            sidebar_area: Cell::new(Rect::default()),
            pending_click: None,
            pending_connections_click: None,
        }
    }

    #[tokio::test]
    async fn memory_errors_preserve_existing_content_and_editor() {
        let mut app = test_app().await;
        let path = commands::memory_path(Path::new(&app.cwd));
        assert_eq!(read_memory(&path).unwrap(), "");
        std::fs::create_dir(&path).unwrap();
        assert!(app.execute_chat_command_args("/memory", "").is_err());
        assert!(
            app.execute_chat_command_args("/memory", "append text")
                .is_err()
        );
        assert!(path.is_dir());

        let mut editor = Editor::new();
        editor.set("unsaved text".into());
        app.memory_editor = Some(editor);
        app.key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL))
            .await;
        assert_eq!(app.memory_editor.as_ref().unwrap().text(), "unsaved text");
        std::fs::remove_dir(&path).unwrap();
        app.key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL))
            .await;
        assert!(app.memory_editor.is_none());
        assert_eq!(std::fs::read_to_string(path).unwrap(), "unsaved text");
    }

    #[tokio::test]
    async fn paste_targets_the_active_editor_and_respects_dialogs() {
        let mut app = test_app().await;
        app.paste("hello\r\nworld");
        assert_eq!(app.input.text(), "hello\nworld");
        app.memory_editor = Some(Editor::new());
        app.paste("memory");
        assert_eq!(app.memory_editor.as_ref().unwrap().text(), "memory");
        assert_eq!(app.input.text(), "hello\nworld");
        app.help_open = true;
        app.paste("ignored");
        assert_eq!(app.memory_editor.as_ref().unwrap().text(), "memory");
    }

    #[tokio::test]
    async fn collect_streams_reasoning_metrics_and_tool_events_into_transcript() {
        let mut app = test_app().await;
        app.turn = 1;
        let user = SessionEvent::UserMessage {
            turn: 1,
            text: "inspect a.txt".to_owned(),
            timestamp: unix_seconds(),
        };
        app.session.append(&user).unwrap();
        app.session_state.apply(&user);
        let (sender, receiver) = mpsc::unbounded_channel();
        app.pending = Some(Pending {
            request: "inspect a.txt".to_owned(),
            text: String::new(),
            reasoning: String::new(),
            cancel: Cancellation::default(),
            replies: receiver,
            started: Instant::now(),
            generated_chars: 0,
            chunks: VecDeque::new(),
            metrics: None,
        });

        sender
            .send(Reply::Event(AgentEvent::ReasoningDelta(
                "plan the read".to_owned(),
            )))
            .unwrap();
        assert!(app.collect());
        let pending = app.pending.as_ref().unwrap();
        assert_eq!(pending.reasoning, "plan the read");
        let rendered: String = app
            .chat_text(80)
            .lines
            .iter()
            .flat_map(|line| &line.spans)
            .map(|span| span.content.as_ref())
            .collect();
        assert!(rendered.contains("thinking…"));
        assert!(rendered.contains("plan the read"));

        let mut metrics = ResponseMetrics::new(
            120,
            400,
            30,
            80,
            200.0,
            "mock-model".to_owned(),
            "assistant".to_owned(),
            Some(0.001),
            false,
        );
        metrics.measurements_v1 = true;
        metrics.observed_ttft_ms = Some(120);
        metrics.request_elapsed_ms = Some(520);
        sender
            .send(Reply::Event(AgentEvent::TextDelta("Answer".to_owned())))
            .unwrap();
        sender
            .send(Reply::Event(AgentEvent::Metrics(metrics.clone())))
            .unwrap();
        sender
            .send(Reply::Event(AgentEvent::MessageComplete {
                message: Message {
                    role: MessageRole::Assistant,
                    content: vec![
                        ContentBlock::Text {
                            text: "Answer".to_owned(),
                        },
                        ContentBlock::ToolUse {
                            id: "call-1".to_owned(),
                            name: "read_file".to_owned(),
                            input: serde_json::json!({"path": "a.txt"}),
                        },
                    ],
                },
                reasoning: Some("plan the read".to_owned()),
                interrupted: false,
            }))
            .unwrap();
        sender
            .send(Reply::Event(AgentEvent::ToolStart {
                id: "call-1".to_owned(),
                name: "read_file".to_owned(),
                description: "a.txt".to_owned(),
                input: serde_json::json!({"path": "a.txt"}),
            }))
            .unwrap();
        sender
            .send(Reply::Event(AgentEvent::ToolResult {
                id: "call-1".to_owned(),
                name: "read_file".to_owned(),
                output: "contents".to_owned(),
                is_error: false,
                diff: None,
                duration_ms: None,
            }))
            .unwrap();
        assert!(app.collect());
        assert_eq!(
            app.pending.as_ref().unwrap().metrics.as_ref().unwrap().tps,
            200.0
        );
        assert_eq!(app.session_state.metrics.len(), 1);
        assert_eq!(app.session_state.transcript.len(), 3);
        let assistant = app
            .session_state
            .transcript
            .iter()
            .find_map(|entry| match &entry.kind {
                TranscriptKind::Assistant {
                    reasoning,
                    tool_calls,
                    metrics,
                    ..
                } => Some((reasoning, tool_calls, metrics)),
                _ => None,
            })
            .unwrap();
        assert_eq!(assistant.0.as_deref(), Some("plan the read"));
        assert_eq!(assistant.1.len(), 1);
        assert_eq!(assistant.1[0].1, "read_file");
        assert_eq!(assistant.1[0].2["path"], "a.txt");
        assert_eq!(assistant.2.as_ref().unwrap().ttft_ms, 120);
        assert_eq!(assistant.2.as_ref().unwrap().decode_ms, 400);
        let rendered: String = app
            .chat_text(80)
            .lines
            .iter()
            .flat_map(|line| &line.spans)
            .map(|span| span.content.as_ref())
            .collect();
        assert!(rendered.contains("1 command, 1 thought"));
        assert!(rendered.contains("200.0 output tok/s"));
    }
    #[test]
    fn base64_and_selection_text_work_on_logical_lines() {
        assert_eq!(base64_encode(b"hello"), "aGVsbG8=");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b""), "");
    }

    #[tokio::test]
    async fn mouse_selection_uses_logical_lines_and_commands_mutate_session() {
        let mut app = test_app().await;
        let lines = vec![
            Line::raw("first line".to_string()),
            Line::raw("second line".to_string()),
        ];
        let area = Rect::new(1, 2, 40, 3);
        app.record_view(Page::Chat, area, 0, &lines);
        app.selection = Some(Selection {
            page: Page::Chat,
            anchor: (0, 2),
            end: (1, 6),
        });
        assert_eq!(app.selection_text().as_deref(), Some("rst line\nsecond"));

        app.execute_chat_command_args("/todo", "add write tests")
            .unwrap();
        assert_eq!(app.todos.lock().unwrap().len(), 1);
        app.execute_chat_command_args("/permissions", "allow read_file")
            .unwrap();
        assert!(
            app.config
                .permissions
                .allow
                .contains(&"read_file".to_owned())
        );
        app.execute_chat_command_args("/plan", "").unwrap();
        assert_eq!(app.mode, AccessMode::Plan);
        #[cfg(feature = "council")]
        {
            app.execute_chat_command_args("/roles", "set planner main 0.5")
                .unwrap();
            let planner = app
                .config
                .roles
                .iter()
                .find(|role| role.name == "planner")
                .unwrap();
            assert!((planner.temperature - 0.5).abs() < 0.001);
        }

        let old_session = app.session.id.clone();
        app.execute_chat_command_args("/clear", "").unwrap();
        assert_ne!(app.session.id, old_session);
        assert!(app.history.is_empty());
        app.execute_chat_command_args("/export", "").unwrap();
        let export = Path::new(&app.cwd).join(format!("accordcode-{}.md", app.session.id));
        assert!(export.is_file());
        let before_fork = app.session_store.list().unwrap().len();
        app.execute_chat_command_args("/fork", "").unwrap();
        assert_eq!(app.session_store.list().unwrap().len(), before_fork + 1);
        let fork_id = app
            .session_store
            .list()
            .unwrap()
            .into_iter()
            .map(|meta| meta.id)
            .find(|id| id != &app.session.id)
            .unwrap();
        app.execute_chat_command_args("/resume", &fork_id).unwrap();
        assert_eq!(app.session.id, fork_id);
        app.execute_chat_command_args("/todo", "add resumed task")
            .unwrap();
        app.execute_chat_command_args("/todo", "done 1").unwrap();
        // rewind point 1 (before the first user message) restores dialog/code
        let checkpoint = app.session_state.checkpoints.first().cloned();
        if let Some(point) = checkpoint {
            app.execute_chat_command_args("/rewind", "1 both").unwrap();
            assert!(app.session_state.checkpoints.len() < 5);
            let _ = point;
        }
    }
    fn render_test_app(app: &App, width: u16, height: u16) {
        let backend = ratatui::backend::TestBackend::new(width, height);
        let mut terminal = ratatui::Terminal::new(backend).unwrap();
        terminal.draw(|frame| app.render(frame)).unwrap();
    }

    #[tokio::test]
    async fn help_scrolls_on_small_terminals_and_resets_when_reopened() {
        let mut app = test_app().await;
        app.execute_chat_command_args("/help", "").unwrap();
        render_test_app(&app, 50, 12);
        assert!(app.help_max_scroll.get() > 0);
        app.key(KeyEvent::new(KeyCode::End, KeyModifiers::NONE))
            .await;
        assert_eq!(app.help_scroll, app.help_max_scroll.get());
        app.mouse(MouseInput {
            kind: MouseKind::ScrollUp,
            column: 1,
            row: 1,
            modifiers: KeyModifiers::NONE,
        });
        assert!(app.help_scroll < app.help_max_scroll.get());
        app.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE))
            .await;
        app.execute_chat_command_args("/help", "").unwrap();
        assert_eq!(app.help_scroll, 0);
    }

    #[tokio::test]
    async fn clear_shortcut_preserves_paused_queue_until_explicit_discard() {
        let mut app = test_app().await;
        let id = app.session.id.clone();
        app.queued_messages.push_back("retry".into());
        app.input.set("черновик".into());
        let clear = KeyEvent::new(KeyCode::Char('l'), KeyModifiers::CONTROL);
        assert!(app.chat_key(clear).is_err());
        assert_eq!(app.session.id, id);
        assert_eq!(app.queued_messages, ["retry"]);
        assert_eq!(app.input.text(), "черновик");
        app.chat_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE))
            .unwrap();
        app.chat_key(clear).unwrap();
        assert_ne!(app.session.id, id);
        assert_eq!(app.input.text(), "черновик");
    }

    #[tokio::test]
    async fn clear_command_preserves_paused_queue_from_chat_and_council() {
        let mut app = test_app().await;
        let id = app.session.id.clone();
        app.queued_messages.extend(["retry".into(), "next".into()]);
        app.input.set("/clear".into());
        let enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
        assert!(app.chat_key(enter).is_err());
        app.open(Page::Council).unwrap();
        app.council_input.set("/clear".into());
        assert!(app.council_key(enter).is_err());
        assert_eq!(app.session.id, id);
        assert_eq!(app.queued_messages, ["retry", "next"]);
        assert_eq!(app.council_input.text(), "/clear");
    }

    #[tokio::test]
    async fn resumed_session_restores_its_prompt_history() {
        let mut app = test_app().await;
        let id = app.session.id.clone();
        app.session
            .append(&SessionEvent::UserMessage {
                turn: 1,
                text: "earlier prompt".into(),
                timestamp: 1,
            })
            .unwrap();
        app.input_history.push("other session".into());
        app.resume_session(&id).unwrap();
        app.history_previous();
        assert_eq!(app.input.text(), "earlier prompt");
        app.reset_session().unwrap();
        assert!(app.input_history.is_empty());
    }

    fn click_action<F>(app: &mut App, predicate: F)
    where
        F: Fn(&ClickAction) -> bool,
    {
        let found = app
            .hit_regions
            .borrow()
            .iter()
            .find(|region| predicate(&region.action))
            .map(|region| {
                (
                    region.rect.x + region.rect.width / 2,
                    region.rect.y,
                    region.action.clone(),
                )
            })
            .expect("click target should be rendered");
        app.mouse(MouseInput {
            kind: MouseKind::Down(MouseButton::Left),
            column: found.0,
            row: found.1,
            modifiers: KeyModifiers::NONE,
        });
        app.mouse(MouseInput {
            kind: MouseKind::Up(MouseButton::Left),
            column: found.0,
            row: found.1,
            modifiers: KeyModifiers::NONE,
        });
        let _ = found.2;
    }

    #[tokio::test]
    async fn clicking_arrows_expands_and_collapses_reasoning_and_tool_blocks() {
        let mut app = test_app().await;
        app.session_state.transcript = vec![
            TranscriptEntry {
                turn: 1,
                kind: TranscriptKind::Assistant {
                    text: "answer".to_owned(),
                    reasoning: Some("secret thought".to_owned()),
                    tool_calls: vec![(
                        "call_1".to_owned(),
                        "bash".to_owned(),
                        serde_json::json!({"command": "echo hi"}),
                    )],
                    interrupted: false,
                    metrics: None,
                },
            },
            TranscriptEntry {
                turn: 1,
                kind: TranscriptKind::ToolResult {
                    id: "test-call".into(),
                    name: "bash".to_owned(),
                    output: "tool output line".to_owned(),
                    is_error: false,
                    diff: None,
                    duration_ms: None,
                },
            },
        ];
        let text = |app: &App| {
            app.chat_lines(80)
                .into_iter()
                .map(|line| line_plain(&line.line))
                .collect::<Vec<_>>()
                .join("\n")
        };
        assert!(!text(&app).contains("secret thought"));
        assert!(!text(&app).contains("tool output line"));
        assert!(text(&app).contains("1 command, 1 thought"));
        app.chat_key(KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL))
            .unwrap();
        assert!(text(&app).contains("▸ thinking"));
        app.chat_key(KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL))
            .unwrap();
        assert!(!text(&app).contains("▸ thinking"));
        render_test_app(&app, 100, 30);
        click_action(&mut app, |action| {
            matches!(action, ClickAction::Toggle(CollapseKey::TurnActions(0)))
        });
        assert!(text(&app).contains("▸ thinking"));

        render_test_app(&app, 100, 30);
        click_action(&mut app, |action| {
            matches!(
                action,
                ClickAction::Toggle(CollapseKey::AssistantReasoning(0))
            )
        });
        assert!(text(&app).contains("secret thought"));
        assert!(text(&app).contains("▾ thinking"));

        render_test_app(&app, 100, 30);
        click_action(&mut app, |action| {
            matches!(
                action,
                ClickAction::Toggle(CollapseKey::AssistantTool(0, 0))
            )
        });
        assert!(text(&app).contains("\"command\": \"echo hi\""));

        render_test_app(&app, 100, 30);
        click_action(&mut app, |action| {
            matches!(action, ClickAction::Toggle(CollapseKey::ToolResult(1)))
        });
        assert!(text(&app).contains("tool output line"));
        assert!(text(&app).contains("↳ result · ok"));

        render_test_app(&app, 100, 30);
        click_action(&mut app, |action| {
            matches!(
                action,
                ClickAction::Toggle(CollapseKey::AssistantReasoning(0))
            )
        });
        assert!(!text(&app).contains("secret thought"));
        assert!(text(&app).contains("▸ thinking"));
    }

    #[tokio::test]
    async fn custom_command_palette_and_queue_use_expanded_prompt() {
        let mut app = test_app().await;
        let dir = Path::new(&app.cwd).join(".accordcode/commands");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("zzcustom.md"), "Inspect $ARGUMENTS").unwrap();
        app.input.set("/zzc".to_owned());
        render_test_app(&app, 100, 30);
        assert!(app.hit_regions.borrow().iter().any(|region| matches!(&region.action, ClickAction::PaletteCommand(name) if name == "/zzcustom")));
        app.chat_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE))
            .unwrap();
        assert_eq!(app.input.text(), "/zzcustom");
        let (_sender, receiver) = mpsc::unbounded_channel();
        app.pending = Some(Pending {
            request: String::new(),
            text: String::new(),
            reasoning: String::new(),
            cancel: Cancellation::default(),
            replies: receiver,
            started: Instant::now(),
            generated_chars: 0,
            chunks: VecDeque::new(),
            metrics: None,
        });
        app.input.set("/zzcustom file.rs".to_owned());
        app.chat_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap();
        assert_eq!(
            app.queued_messages.front().map(String::as_str),
            Some("Inspect file.rs")
        );
        app.input.set("/zzc".to_owned());
        render_test_app(&app, 100, 30);
        click_action(
            &mut app,
            |action| matches!(action, ClickAction::PaletteCommand(name) if name == "/zzcustom"),
        );
        assert_eq!(
            app.queued_messages.back().map(String::as_str),
            Some("Inspect ")
        );
        let skill = Path::new(&app.cwd).join(".accordcode/skills/queue-skill");
        std::fs::create_dir_all(&skill).unwrap();
        std::fs::write(
            skill.join("SKILL.md"),
            "---\nname: queue-skill\ndescription: test\ndisable-model-invocation: true\n---\n",
        )
        .unwrap();
        app.input.set("/skill".into());
        app.chat_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE))
            .unwrap();
        assert_eq!(app.input.text(), "/skill ");
        assert!(
            app.chat_palette()
                .iter()
                .any(|(name, desc)| name == "/skill queue-skill" && desc == "test")
        );
        app.input.set("/skills".into());
        assert_eq!(app.selected_palette_command().as_deref(), Some("/skills"));
        app.input.set("/skill queue-sk".into());
        render_test_app(&app, 100, 30);
        assert!(app.hit_regions.borrow().iter().any(|region| matches!(&region.action, ClickAction::PaletteCommand(name) if name == "/skill queue-skill")));
        app.chat_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE))
            .unwrap();
        assert_eq!(app.input.text(), "/skill queue-skill ");
        assert!(app.chat_palette().is_empty());
        app.run_palette_command("/skill queue-skill").unwrap();
        assert_eq!(app.input.text(), "/skill queue-skill ");
        app.input.set("/skill queue-skill check this".to_owned());
        app.chat_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap();
        let queued = app.queued_messages.back().unwrap();
        assert!(queued.contains("queue-skill/SKILL.md"));
        assert!(queued.ends_with("check this"));
    }

    #[tokio::test]
    async fn clicking_permission_palette_and_mode_buttons_works() {
        let mut app = test_app().await;
        let (sender, mut receiver) = oneshot::channel();
        app.permission_prompt = Some(PermissionPrompt {
            tool: "bash".to_owned(),
            description: "echo hi".to_owned(),
            pattern: "bash:echo hi*".to_owned(),
            one_time: false,
            reply: Some(sender),
        });
        render_test_app(&app, 100, 30);
        click_action(&mut app, |action| {
            matches!(action, ClickAction::Permission(PermissionReply::Allow))
        });
        assert!(app.permission_prompt.is_none());
        assert_eq!(receiver.try_recv().unwrap(), PermissionReply::Allow);

        app.input.set("/".to_owned());
        render_test_app(&app, 100, 30);
        assert!(
            app.hit_regions
                .borrow()
                .iter()
                .any(|region| matches!(&region.action, ClickAction::PaletteCommand(name) if name == "/context"))
        );
        click_action(
            &mut app,
            |action| matches!(action, ClickAction::PaletteCommand(name) if name == "/context"),
        );
        assert!(app.input.is_empty());
        assert!(app.session_state.transcript.iter().any(|entry| {
            matches!(&entry.kind, TranscriptKind::Notice(text) if text.contains("Context:"))
        }));

        render_test_app(&app, 100, 30);
        click_action(&mut app, |action| matches!(action, ClickAction::CycleMode));
        assert_eq!(app.mode, AccessMode::Write);

        render_test_app(&app, 100, 30);
        click_action(&mut app, |action| {
            matches!(action, ClickAction::OpenConnections)
        });
        assert_eq!(app.page, Page::Connections);
    }

    #[tokio::test]
    async fn ctrl_c_interrupts_waiting_input_and_preserves_other_events() {
        let (sender, mut receiver) = mpsc::unbounded_channel();
        let mut deferred = VecDeque::new();
        let typed = InputEvent::Key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE));
        sender.send(typed.clone()).unwrap();
        sender
            .send(InputEvent::Key(KeyEvent::new(
                KeyCode::Char('c'),
                KeyModifiers::CONTROL,
            )))
            .unwrap();
        let result = interruptible_key(std::future::pending(), &mut receiver, &mut deferred).await;
        assert_eq!(result, None);
        assert_eq!(deferred.pop_front(), Some(typed));
    }

    #[tokio::test]
    async fn ctrl_c_quits_with_draft_or_dialog_and_cancels_running_response() {
        let mut app = test_app().await;
        app.input.set("unsent draft".into());
        app.trust_prompt = true;
        let (_sender, receiver) = mpsc::unbounded_channel();
        let cancel = Cancellation::default();
        app.pending = Some(Pending {
            request: String::new(),
            text: String::new(),
            reasoning: String::new(),
            cancel: cancel.clone(),
            replies: receiver,
            started: Instant::now(),
            generated_chars: 0,
            chunks: VecDeque::new(),
            metrics: None,
        });
        assert!(
            app.key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL))
                .await
        );
        assert!(cancel.is_cancelled());
    }

    #[tokio::test]
    async fn trust_prompt_accept_saves_directory_and_decline_quits() {
        let mut app = test_app().await;
        app.trust_prompt = true;
        render_test_app(&app, 100, 30);
        assert!(
            app.hit_regions
                .borrow()
                .iter()
                .any(|region| matches!(region.action, ClickAction::TrustAccept))
        );
        let mode_region = app
            .hit_regions
            .borrow()
            .iter()
            .find(|region| matches!(region.action, ClickAction::CycleMode))
            .map(|region| (region.rect.x + 1, region.rect.y))
            .expect("footer mode hit should exist");
        app.mouse(MouseInput {
            kind: MouseKind::Down(MouseButton::Left),
            column: mode_region.0,
            row: mode_region.1,
            modifiers: KeyModifiers::NONE,
        });
        assert_eq!(app.mode, AccessMode::Auto);
        click_action(&mut app, |action| {
            matches!(action, ClickAction::TrustAccept)
        });
        assert!(!app.trust_prompt);
        assert!(!app.quit_requested);
        assert!(app.config.is_directory_trusted(Path::new(&app.cwd)));
        let loaded = app.config_store.load().unwrap();
        assert!(loaded.is_directory_trusted(Path::new(&app.cwd)));

        let mut app = test_app().await;
        app.trust_prompt = true;
        render_test_app(&app, 100, 30);
        click_action(&mut app, |action| {
            matches!(action, ClickAction::TrustDecline)
        });
        assert!(!app.trust_prompt);
        assert!(app.quit_requested);
    }

    fn rendered_text(app: &App, width: usize) -> String {
        app.chat_text(width)
            .lines
            .iter()
            .map(line_plain)
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn rendered_screen(app: &App, width: u16, height: u16) -> String {
        let backend = ratatui::backend::TestBackend::new(width, height);
        let mut terminal = ratatui::Terminal::new(backend).unwrap();
        terminal.draw(|frame| app.render(frame)).unwrap();
        extract_screen_lines(terminal.backend().buffer(), Rect::new(0, 0, width, height)).join("\n")
    }

    #[tokio::test]
    async fn reasoning_command_and_footer_show_actual_fallback() {
        let mut app = test_app().await;
        app.profile = Some(
            serde_json::from_value(serde_json::json!({
                "id":"test", "name":"Test", "base_url":"https://api.openai.com/v1",
                "protocol":"open_ai_chat_completions", "auth":{"type":"api_key", "data":"dummy"},
                "model_ids":["gpt-5"]
            }))
            .unwrap(),
        );
        app.execute_chat_command_args("/reasoning", "high").unwrap();
        assert_eq!(app.reasoning_label(), "high");
        app.profile.as_mut().unwrap().base_url = "https://example.com/v1".into();
        assert_eq!(app.reasoning_label(), "auto (fallback)");
        assert!(
            app.execute_chat_command_args("/reasoning", "nonsense")
                .is_err()
        );
        assert_eq!(app.config.reasoning_effort, ReasoningEffort::High);
        app.execute_chat_command_args("/reasoning", "auto").unwrap();
        assert_eq!(app.reasoning_label(), "auto");
        app.clear_notice();
        render_test_app(&app, 120, 24);
        click_action(&mut app, |action| {
            matches!(action, ClickAction::CycleReasoning)
        });
        assert_eq!(app.config.reasoning_effort, ReasoningEffort::Low);
        assert_eq!(app.reasoning_label(), "auto (fallback)");
    }

    #[tokio::test]
    async fn empty_chat_shows_mascot_without_welcome_block() {
        let app = test_app().await;
        let screen = rendered_screen(&app, 100, 24);
        assert!(screen.contains("▄▀█▀▄ █▀█▀█"));
        assert!(screen.contains("AccordCode"));
        assert!(!screen.contains("Welcome to AccordCode"));
        assert!(!screen.contains("Ask a question or describe a task"));
    }

    #[tokio::test]
    async fn image_attachment_is_atomic_when_input_is_full() {
        let mut app = test_app().await;
        app.input.set("x".repeat(INPUT_LIMIT - 5));
        let before = app.input.text().to_owned();
        assert!(!app.attach_image(std::path::Path::new("/tmp/test.png")));
        assert_eq!(app.input.text(), before);
        app.input.clear();
        assert!(!app.attach_image(std::path::Path::new("/tmp/bad\nname.png")));
        assert!(app.input.is_empty());
        assert!(app.attach_image(std::path::Path::new("/tmp/test.png")));
        assert_eq!(app.input.text(), "[image:/tmp/test.png]");
    }

    #[tokio::test]
    async fn attached_images_have_short_labels_and_backspace_removes_one() {
        let mut app = test_app().await;
        assert!(app.attach_image(std::path::Path::new("/tmp/first.png")));
        assert!(app.attach_image(std::path::Path::new("/tmp/second.jpg")));
        assert_eq!(
            app.input.visual_lines(80).lines,
            vec!["@image1.png@image2.jpg"]
        );
        app.key(KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE))
            .await;
        assert_eq!(app.input.text(), "[image:/tmp/first.png]");
        assert_eq!(app.input.visual_lines(80).lines, vec!["@image1.png"]);
    }

    #[tokio::test]
    async fn council_keys_leave_chat_history_and_draft_intact() {
        let mut app = test_app().await;
        app.input_history = vec!["older".into(), "latest".into()];
        app.input.set("черновик 👩‍💻".into());
        app.history_previous();
        app.open(Page::Council).unwrap();
        let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
        app.council_key(key(KeyCode::Up)).unwrap();
        assert_eq!(app.input.text(), "latest");
        app.council_key(key(KeyCode::Down)).unwrap();
        app.paste("/help");
        app.council_key(key(KeyCode::Enter)).unwrap();
        assert!(app.help_open);
        app.open(Page::Chat).unwrap();
        assert_eq!(app.input.text(), "latest");
        app.chat_key(key(KeyCode::Down)).unwrap();
        assert_eq!(app.input.text(), "черновик 👩‍💻");
    }

    #[tokio::test]
    async fn council_failed_start_preserves_both_editors() {
        let mut app = test_app().await;
        app.input.set("chat".into());
        app.open(Page::Council).unwrap();
        app.paste("task\nsecond line");
        assert!(
            app.council_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
                .is_err()
        );
        assert_eq!(app.page, Page::Connections);
        assert_eq!(app.council_input.text(), "task\nsecond line");
        assert_eq!(app.input.text(), "chat");
    }

    #[tokio::test]
    async fn council_multiline_input_preserves_pasted_lines() {
        let mut app = test_app().await;
        app.open(Page::Council).unwrap();
        app.paste("first\r\nsecond\nthird");
        assert_eq!(app.council_input.text(), "first\nsecond\nthird");
        app.council_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT))
            .unwrap();
        app.paste("fourth");
        assert_eq!(app.council_input.text(), "first\nsecond\nthird\nfourth");
    }

    #[tokio::test]
    #[cfg(feature = "council")]
    async fn council_palette_lists_commands_and_clear_resets_council_view() {
        let mut app = test_app().await;
        app.execute_chat_command_args("/council", "").unwrap();
        app.council_view.phases.push(PhaseView {
            role: "planner".to_owned(),
            phase: "planner".to_owned(),
            model: "model".to_owned(),
            status: "completed".to_owned(),
            text: "old plan".to_owned(),
            ..Default::default()
        });
        app.council_input.set("/".to_owned());
        render_test_app(&app, 100, 32);
        assert!(app.hit_regions.borrow().iter().any(|region| {
            matches!(&region.action, ClickAction::PaletteCommand(name) if name == "/help")
        }));
        assert!(app.hit_regions.borrow().iter().any(|region| {
            matches!(&region.action, ClickAction::PaletteCommand(name) if name == "/clear")
        }));
        let screen = rendered_screen(&app, 100, 32);
        assert!(screen.contains("Commands"));
        assert!(screen.contains("/clear"));

        app.council_input.set("/cl".to_owned());
        render_test_app(&app, 100, 30);
        assert!(app.hit_regions.borrow().iter().any(|region| {
            matches!(&region.action, ClickAction::PaletteCommand(name) if name == "/clear")
        }));
        let old_session = app.session.id.clone();
        app.council_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap();
        assert_eq!(app.page, Page::Council);
        assert_ne!(app.session.id, old_session);
        assert!(app.council_view.phases.is_empty());
        assert!(app.council_input.is_empty());

        // /clear from chat also clears the cached Council workspace.
        app.council_view.phases.push(PhaseView {
            role: "critic".to_owned(),
            phase: "critic".to_owned(),
            text: "stale".to_owned(),
            ..Default::default()
        });
        app.execute_chat_command_args("/clear", "").unwrap();
        assert!(app.council_view.phases.is_empty());
        assert!(app.council_view.report.is_empty());
    }

    #[tokio::test]
    async fn council_progress_identifies_active_and_completed_phases() {
        let mut app = test_app().await;
        app.council_view.running = true;
        app.council_view.current = Some(1);
        app.council_view.phases = vec![
            PhaseView {
                role: "planner".into(),
                phase: "plan".into(),
                status: "completed".into(),
                ..Default::default()
            },
            PhaseView {
                role: "critic".into(),
                phase: "review".into(),
                model: "test-model".into(),
                status: "running".into(),
                ..Default::default()
            },
        ];
        let text = app
            .council_transcript_lines(120)
            .iter()
            .map(|line| line_plain(&line.line))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            text.contains("Working: critic · review · test-model · 1 phases completed"),
            "{text}"
        );
    }

    #[tokio::test]
    async fn council_workspace_shows_four_agents_and_output() {
        let mut app = test_app().await;
        app.page = Page::Council;
        app.council_view = CouncilView {
            phases: vec![
                PhaseView {
                    role: "planner".to_owned(),
                    phase: "planner".to_owned(),
                    model: "model".to_owned(),
                    status: "completed".to_owned(),
                    text: r#"{"steps":["Plan step"],"files_to_touch":[],"risks":[]}"#.to_owned(),
                    reasoning: "planner thoughts".to_owned(),
                    ..Default::default()
                },
                PhaseView {
                    role: "critic".to_owned(),
                    phase: "critic".to_owned(),
                    model: "model".to_owned(),
                    status: "completed".to_owned(),
                    text: "APPROVE".to_owned(),
                    reasoning: "critic thoughts".to_owned(),
                    ..Default::default()
                },
                PhaseView {
                    role: "implementer".to_owned(),
                    phase: "implementer".to_owned(),
                    model: "model".to_owned(),
                    status: "completed".to_owned(),
                    text: "Implemented feature".to_owned(),
                    reasoning: "implementer thoughts".to_owned(),
                    tools: vec![CouncilToolTrace {
                        id: "t1".to_owned(),
                        name: "edit_file".to_owned(),
                        description: "main.rs".to_owned(),
                        output: "edited main.rs".to_owned(),
                        is_error: false,
                    }],
                    ..Default::default()
                },
                PhaseView {
                    role: "reviewer".to_owned(),
                    phase: "reviewer".to_owned(),
                    model: "model".to_owned(),
                    status: "completed".to_owned(),
                    text: "APPROVE".to_owned(),
                    reasoning: "reviewer thoughts".to_owned(),
                    ..Default::default()
                },
            ],
            current: Some(3),
            diff: "--- a/main.rs\n+++ b/main.rs\n@@ -1 +1 @@\n-old\n+new".to_owned(),
            report: "Council report · auto mode · spent 10 tokens".to_owned(),
            running: false,
            ok: true,
            task: "Build feature".to_owned(),
        };
        let screen = rendered_screen(&app, 120, 50);
        for needle in [
            "Planner",
            "Critic",
            "Implementer",
            "Reviewer",
            "Output",
            "planner thoughts",
            "critic thoughts",
            "implementer thoughts",
            "reviewer thoughts",
            "Final output",
            "Plan step",
            "Implemented feature",
            "Council report",
        ] {
            assert!(screen.contains(needle), "missing {needle} in:\n{screen}");
        }
    }

    #[tokio::test]
    async fn metrics_and_command_output_render_cleanly() {
        let mut app = test_app().await;
        let mut metrics = ResponseMetrics::new(
            1500,
            400,
            10,
            50,
            88.8,
            "model".to_owned(),
            "assistant".to_owned(),
            None,
            false,
        );
        metrics.measurements_v1 = true;
        metrics.observed_ttft_ms = Some(1500);
        metrics.request_elapsed_ms = Some(1900);
        app.session_state.transcript.push(TranscriptEntry {
            turn: 1,
            kind: TranscriptKind::Assistant {
                text: "Answer".to_owned(),
                reasoning: None,
                tool_calls: Vec::new(),
                interrupted: false,
                metrics: Some(metrics),
            },
        });
        app.output("Permission rules:\n  allow: none\n  deny: file*");
        assert_eq!(
            app.session_state
                .transcript
                .iter()
                .filter(|entry| matches!(entry.kind, TranscriptKind::Notice(_)))
                .count(),
            1
        );
        let rendered = rendered_text(&app, 80);
        assert!(rendered.contains("88.8 output tok/s (request avg) · TTFT 1.5s"));
        assert!(rendered.contains("TTFT"));
        assert!(!rendered.contains(" out "));
        assert!(rendered.contains("  │ Permission rules:"));
        assert!(rendered.contains("  │   allow: none"));
        assert!(rendered.contains("  │   deny: file*"));
        assert_eq!(rendered.matches("  · ").count(), 0);
    }

    #[tokio::test]
    async fn archive_hides_sessions_without_losing_metadata_or_history() {
        let mut app = test_app().await;
        let id = app.session.id.clone();
        app.execute_chat_command_args("/session", "rename Work")
            .unwrap();
        app.execute_chat_command_args("/session", "pin").unwrap();
        app.execute_chat_command_args("/sessions", "archive")
            .unwrap();
        assert!(!app.session_store.list().unwrap().iter().any(|m| m.id == id));
        assert_ne!(app.session_store.latest_id().unwrap(), Some(id.clone()));
        assert!(app.session_store.load(&id).is_ok());
        let list = commands::session_archive(&app.session_store, &id, "archived").unwrap();
        assert!(list.contains(&format!("{id} · Work")));
        assert!(
            app.execute_chat_command_args("/sessions", "restore ../bad")
                .is_err()
        );
        app.execute_chat_command_args("/sessions", &format!("restore {id}"))
            .unwrap();
        assert!(
            app.session_store
                .list()
                .unwrap()
                .iter()
                .any(|m| m.id == id && m.pinned && m.first_message == "Work")
        );
    }

    #[tokio::test]
    async fn session_names_and_pins_survive_reload() {
        let mut app = test_app().await;
        app.execute_chat_command_args("/session", "rename Important work")
            .unwrap();
        app.execute_chat_command_args("/session", "pin").unwrap();
        let sessions = app.session_store.list().unwrap();
        let meta = sessions
            .iter()
            .find(|meta| meta.id == app.session.id)
            .unwrap();
        assert_eq!(meta.first_message, "Important work");
        assert!(meta.pinned);
        app.execute_chat_command_args("/session", "unpin").unwrap();
        app.execute_chat_command_args("/session", "rename-reset")
            .unwrap();
        let sessions = app.session_store.list().unwrap();
        let meta = sessions
            .iter()
            .find(|meta| meta.id == app.session.id)
            .unwrap();
        assert!(!meta.pinned);
        assert_ne!(meta.first_message, "Important work");
    }

    #[tokio::test]
    async fn sidebar_keeps_cursor_in_chat_composer() {
        let mut app = test_app().await;
        app.sessions_sidebar = true;
        app.input.set("draft".into());
        let backend = ratatui::backend::TestBackend::new(120, 40);
        let mut terminal = ratatui::Terminal::new(backend).unwrap();
        terminal.draw(|frame| app.render(frame)).unwrap();
        let cursor = terminal.get_cursor_position().unwrap();
        assert!(cursor.x >= app.sidebar_area.get().right(), "{cursor:?}");
        assert!(cursor.y > app.sidebar_area.get().y + 3, "{cursor:?}");
    }

    #[tokio::test]
    async fn sidebar_wheel_does_not_scroll_chat_and_active_reply_blocks_switch() {
        let mut app = test_app().await;
        app.sessions_sidebar = true;
        app.sidebar_area.set(Rect {
            x: 0,
            y: 4,
            width: 20,
            height: 20,
        });
        app.add_hit(
            Rect {
                x: 0,
                y: 8,
                width: 20,
                height: 2,
            },
            ClickAction::SessionSelect(0),
        );
        app.mouse(MouseInput {
            kind: MouseKind::ScrollUp,
            column: 2,
            row: 8,
            modifiers: KeyModifiers::NONE,
        });
        assert_eq!(app.scroll, 0);
        for row in [4, 23] {
            app.mouse(MouseInput {
                kind: MouseKind::ScrollUp,
                column: 2,
                row,
                modifiers: KeyModifiers::NONE,
            });
            assert_eq!(app.scroll, 0);
        }
        app.mouse(MouseInput {
            kind: MouseKind::ScrollUp,
            column: 30,
            row: 8,
            modifiers: KeyModifiers::NONE,
        });
        assert_eq!(app.scroll, 3);
        let (_, replies) = mpsc::unbounded_channel();
        app.pending = Some(Pending {
            request: String::new(),
            text: String::new(),
            reasoning: String::new(),
            cancel: Cancellation::default(),
            replies,
            started: Instant::now(),
            generated_chars: 0,
            chunks: VecDeque::new(),
            metrics: None,
        });
        let id = app.session.id.clone();
        assert!(app.resume_session("missing").is_err());
        assert_eq!(app.session.id, id);
        assert!(app.pending.is_some());
    }

    #[tokio::test]
    async fn narrow_dialogs_keep_actions_and_dismissal() {
        let mut app = test_app().await;
        app.cwd = format!("/{}Конец", "путь/👩‍💻/".repeat(40));
        app.trust_prompt = true;
        for width in [32, 40, 60, 80, 120, 160] {
            let screen = rendered_screen(&app, width, 24);
            assert!(screen.contains("Конец"), "{screen}");
            assert!(
                app.hit_regions
                    .borrow()
                    .iter()
                    .any(|r| matches!(r.action, ClickAction::TrustDecline))
            );
        }
    }
    #[tokio::test]
    async fn action_errors_and_file_types_survive_folding() {
        let mut app = test_app().await;
        let calls = vec![
            (
                "a".into(),
                "read_file".into(),
                serde_json::json!({"path":"отчёт.pdf","page":2}),
            ),
            (
                "b".into(),
                "read_file".into(),
                serde_json::json!({"path":"demo.ipynb"}),
            ),
            (
                "c".into(),
                "read_file".into(),
                serde_json::json!({"path":"pic.png"}),
            ),
            (
                "d".into(),
                "lsp".into(),
                serde_json::json!({"path":"main.rs","action":"diagnostics"}),
            ),
        ];
        app.session_state.transcript = vec![
            TranscriptEntry {
                turn: 1,
                kind: TranscriptKind::Assistant {
                    text: String::new(),
                    reasoning: None,
                    tool_calls: calls,
                    interrupted: false,
                    metrics: None,
                },
            },
            TranscriptEntry {
                turn: 1,
                kind: TranscriptKind::ToolResult {
                    id: "test-call".into(),
                    name: "lsp".into(),
                    output: format!("Unavailable\n{}last line", "line\n".repeat(60)),
                    is_error: true,
                    diff: None,
                    duration_ms: None,
                },
            },
        ];
        assert!(rendered_text(&app, 80).contains("1 error"));
        app.toggle_block(CollapseKey::TurnActions(0));
        let text = rendered_text(&app, 80);
        for expected in [
            "отчёт.pdf · page 2",
            "demo.ipynb",
            "pic.png",
            "diagnostics main.rs",
            "Unavailable",
        ] {
            assert!(text.contains(expected), "{text}");
        }
        app.toggle_block(CollapseKey::ToolResult(1));
        assert!(rendered_text(&app, 80).contains("more lines"));
        assert!(!rendered_text(&app, 80).contains("last line"));
        app.toggle_block(CollapseKey::FullOutput(1));
        assert!(rendered_text(&app, 80).contains("last line"));
    }
    #[tokio::test]
    async fn narrow_queue_rows_fit_and_expose_removal() {
        let mut app = test_app().await;
        app.queued_messages.push_back("👩‍💻Привет".repeat(100));
        for width in [32, 40, 60, 80, 120, 160] {
            let screen = rendered_screen(&app, width, 24);
            assert!(screen.contains("[×]"), "{screen}");
            assert!(
                app.chat_lines(width as usize - 2)
                    .iter()
                    .all(|r| r.line.width() <= width as usize - 2)
            );
        }
        app.input.set("draft".into());
        click_action(&mut app, |a| matches!(a, ClickAction::QueueRemove(0)));
        assert!(app.queued_messages.is_empty());
        assert_eq!(app.input.text(), "draft");
    }
    #[tokio::test]
    async fn queue_click_edits_without_overwriting_draft() {
        let mut app = test_app().await;
        app.queued_messages
            .push_back("original [image:/tmp/test.png]".into());
        app.input.set("draft".into());
        app.handle_click(ClickAction::QueueEdit(0));
        assert_eq!(app.input.text(), "draft");
        assert_eq!(app.queued_messages[0], "original [image:/tmp/test.png]");
        app.input.clear();
        render_test_app(&app, 120, 40);
        click_action(&mut app, |action| {
            matches!(action, ClickAction::QueueEdit(0))
        });
        assert_eq!(
            app.input.text(),
            "/queue replace 1 original [image:/tmp/test.png]"
        );
        app.chat_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap();
        assert_eq!(app.queued_messages[0], "original [image:/tmp/test.png]");
    }

    #[tokio::test]
    async fn queue_command_replaces_and_removes_individual_messages() {
        let mut app = test_app().await;
        app.queued_messages.extend(["one".into(), "two".into()]);
        app.execute_chat_command_args("/queue", "replace 2 updated text")
            .unwrap();
        assert_eq!(app.queued_messages[1], "updated text");
        assert!(app.execute_chat_command_args("/queue", "remove 0").is_err());
        app.execute_chat_command_args("/queue", "remove 1").unwrap();
        assert_eq!(app.queued_messages.front().unwrap(), "updated text");
    }

    #[tokio::test]
    async fn queued_message_previews_hide_image_paths() {
        let mut app = test_app().await;
        app.queued_messages.push_back("First\nline".into());
        app.queued_messages
            .push_back("Look [image:/private/photo.png]".into());
        let screen = rendered_screen(&app, 120, 40);
        assert!(screen.contains("1. First line"));
        assert!(screen.contains("2. Look @image1.png"));
        assert!(!screen.contains("/private/photo.png"));
    }

    #[tokio::test]
    async fn queued_messages_pause_on_error_and_can_be_discarded() {
        let mut app = test_app().await;
        let (sender, replies) = mpsc::unbounded_channel();
        app.pending = Some(Pending {
            request: "first".into(),
            text: String::new(),
            reasoning: String::new(),
            cancel: Cancellation::default(),
            replies,
            started: Instant::now(),
            generated_chars: 0,
            chunks: VecDeque::new(),
            metrics: None,
        });
        app.input.set("second".into());
        app.send().unwrap();
        app.input.set("third".into());
        app.send().unwrap();
        assert_eq!(
            app.queued_messages
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            vec!["second", "third"]
        );
        assert!(app.input.is_empty());
        sender
            .send(Reply::Done(Err(AccordError::invalid("failed"))))
            .unwrap();
        assert!(app.collect());
        assert!(app.pending.is_none());
        assert_eq!(
            app.queued_messages
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            ["first", "second", "third"]
        );
        assert!(app.input.is_empty());
        app.chat_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE))
            .unwrap();
        assert!(app.queued_messages.is_empty());
        assert!(app.input.is_empty());
    }

    fn fail_pending_request(app: &mut App) {
        let (sender, replies) = mpsc::unbounded_channel();
        app.pending = Some(Pending {
            request: "in flight".into(),
            text: String::new(),
            reasoning: String::new(),
            cancel: Cancellation::default(),
            replies,
            started: Instant::now(),
            generated_chars: 0,
            chunks: VecDeque::new(),
            metrics: None,
        });
        sender
            .send(Reply::Done(Err(AccordError::invalid("mock failure"))))
            .unwrap();

        assert!(app.collect());
        assert!(app.pending.is_none());
    }

    #[tokio::test]
    async fn failed_request_keeps_queue_edit_target() {
        for (edit, expected) in [
            (
                "  /queue replace 1 новый\nтекст",
                vec!["in flight", "новый\nтекст", "two"],
            ),
            ("/queue remove 2", vec!["in flight", "one"]),
        ] {
            let mut app = test_app().await;
            app.queued_messages.extend(["one".into(), "two".into()]);
            app.input.set(edit.into());
            fail_pending_request(&mut app);
            app.chat_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
                .unwrap();
            assert_eq!(app.queued_messages, expected);
        }
    }

    #[tokio::test]
    async fn failed_request_does_not_grow_full_queue_on_repeated_retry() {
        let mut app = test_app().await;
        install_test_connection(&app);
        app.queued_messages.extend((1..=8).map(|i| i.to_string()));
        app.input.set("unsent".into());
        fail_pending_request(&mut app);
        app.send().unwrap();
        assert_eq!(app.pending.as_ref().unwrap().request, "in flight");
        assert_eq!(app.queued_messages.len(), 8);
        assert_eq!(app.input.text(), "unsent");
    }

    #[tokio::test]
    async fn failed_queued_request_returns_ahead_of_remaining_queue_and_preserves_draft() {
        let mut app = test_app().await;
        app.queued_messages.push_back("later queued".into());
        app.input.set("draft stays here".into());
        fail_pending_request(&mut app);
        assert_eq!(app.input.text(), "draft stays here");
        assert_eq!(
            app.queued_messages
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            ["in flight", "later queued"]
        );
    }

    fn finish_with_queued_message(app: &mut App) {
        let (sender, replies) = mpsc::unbounded_channel();
        app.pending = Some(Pending {
            request: "first".into(),
            text: String::new(),
            reasoning: String::new(),
            cancel: Cancellation::default(),
            replies,
            started: Instant::now(),
            generated_chars: 0,
            chunks: VecDeque::new(),
            metrics: None,
        });
        app.queued_messages.push_back("queued next".into());
        sender
            .send(Reply::Done(Ok(agent::AgentResult {
                messages: Vec::new(),
                text: "done".into(),
                #[cfg(feature = "council")]
                reasoning: String::new(),
                interrupted: false,
                #[cfg(feature = "council")]
                total_metrics: Vec::new(),
            })))
            .unwrap();

        assert!(app.collect());
    }

    #[tokio::test]
    async fn queued_autocontinuation_preserves_history_draft() {
        let mut app = test_app().await;
        install_test_connection(&app);
        app.input_history = (0..MAX_INPUT_HISTORY).map(|i| format!("old {i}")).collect();
        app.input.set("черновик 👩‍💻".into());
        let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
        app.chat_key(key(KeyCode::Up)).unwrap();
        finish_with_queued_message(&mut app);
        assert_eq!(app.input.text(), format!("old {}", MAX_INPUT_HISTORY - 1));
        app.chat_key(key(KeyCode::Down)).unwrap();
        assert_eq!(app.input.text(), "queued next");
        app.chat_key(key(KeyCode::Down)).unwrap();
        assert_eq!(app.input.text(), "черновик 👩‍💻");
    }

    #[tokio::test]
    async fn queued_autocontinuation_preserves_a_regular_draft() {
        let mut app = test_app().await;
        install_test_connection(&app);
        app.input.set("draft for later".into());
        finish_with_queued_message(&mut app);
        assert_eq!(app.input.text(), "draft for later");
        assert!(app.queued_messages.is_empty());
        assert_eq!(app.pending.as_ref().unwrap().request, "queued next");
    }

    #[tokio::test]
    async fn queued_autocontinuation_pauses_when_queue_command_is_being_edited() {
        let mut app = test_app().await;
        let edit = "  /queue replace 1 corrected";
        app.input.set(edit.into());
        finish_with_queued_message(&mut app);
        assert!(app.pending.is_none());
        assert_eq!(app.queued_messages.front().unwrap(), "queued next");
        assert_eq!(app.input.text(), edit);
        assert!(
            app.notice
                .as_ref()
                .is_some_and(|notice| notice.text.contains("Queue paused"))
        );
        app.chat_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE))
            .unwrap();
        assert!(app.input.is_empty());
        assert_eq!(app.queued_messages.front().unwrap(), "queued next");
    }

    #[test]
    fn streaming_character_count_is_cumulative_across_small_chunks() {
        let (_, replies) = mpsc::unbounded_channel();
        let mut pending = Pending {
            request: String::new(),
            text: String::new(),
            reasoning: String::new(),
            cancel: Cancellation::default(),
            replies,
            started: Instant::now(),
            generated_chars: 0,
            chunks: VecDeque::new(),
            metrics: None,
        };
        for _ in 0..40 {
            push_chunk(&mut pending, 1);
        }
        assert_eq!(pending.generated_chars, 40);
        pending.chunks.pop_front();
        assert_eq!(pending.generated_chars, 40);
    }

    #[tokio::test]
    async fn sidebar_selects_saved_session_and_preserves_chat_draft() {
        let mut app = test_app().await;
        let id = new_session_id();
        let saved = app.session_store.create(&id, &app.cwd, "", "").unwrap();
        saved
            .append(&SessionEvent::UserMessage {
                turn: 1,
                text: "earlier task".into(),
                timestamp: unix_seconds(),
            })
            .unwrap();
        app.input.set("unfinished draft".into());
        app.handle_click(ClickAction::ToggleSessions);
        let position = app
            .session_browser
            .filtered
            .iter()
            .position(|index| app.session_browser.all[*index].id == id)
            .unwrap();
        app.handle_click(ClickAction::SessionSelect(position));
        assert_eq!(app.session.id, id);
        assert_eq!(app.input.text(), "unfinished draft");
    }

    #[tokio::test]
    async fn sidebar_toggle_preserves_draft_and_handles_small_screens() {
        let mut app = test_app().await;
        app.input.set("unfinished draft".to_owned());
        app.handle_click(ClickAction::ToggleSessions);
        assert!(app.sessions_sidebar);
        assert_eq!(app.page, Page::Chat);
        for width in [1, 24, 47, 48, 80] {
            render_test_app(&app, width, 24);
        }
        app.handle_click(ClickAction::ToggleSessions);
        assert!(!app.sessions_sidebar);
        assert_eq!(app.input.text(), "unfinished draft");
    }

    #[tokio::test]
    async fn model_picker_filters_by_provider_and_model() {
        let mut app = test_app().await;
        let first = ConnectionId::try_from("conn-a".to_owned()).unwrap();
        let second = ConnectionId::try_from("conn-b".to_owned()).unwrap();
        let choices = vec![
            ModelChoice {
                connection_id: first.clone(),
                connection_name: "Alpha".to_owned(),
                model_id: "gpt-6.1-sol".to_owned(),
                free: false,
            },
            ModelChoice {
                connection_id: first,
                connection_name: "Alpha".to_owned(),
                model_id: "gpt-6-luna".to_owned(),
                free: true,
            },
            ModelChoice {
                connection_id: second,
                connection_name: "Beta".to_owned(),
                model_id: "am/laguna-xs".to_owned(),
                free: true,
            },
        ];
        let mut picker = ModelPicker::new(
            choices,
            Some("conn-a".to_owned()),
            Some("gpt-6.1-sol".to_owned()),
        );
        assert_eq!(picker.filtered.len(), 3);
        assert_eq!(picker.selected_choice().unwrap().model_id, "gpt-6.1-sol");
        picker.query = "luna".to_owned();
        picker.refilter(None);
        assert_eq!(picker.selected_choice().unwrap().model_id, "gpt-6-luna");
        picker.query = "beta".to_owned();
        picker.refilter(None);
        assert_eq!(picker.filtered.len(), 1);
        assert_eq!(picker.selected_choice().unwrap().connection_name, "Beta");
        app.model_picker = Some(picker);
        render_test_app(&app, 120, 35);
        assert!(
            app.hit_regions
                .borrow()
                .iter()
                .any(|region| matches!(region.action, ClickAction::ModelChoice(_)))
        );
        app.model_picker_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE))
            .unwrap();
        assert!(app.model_picker.is_none());
    }

    #[tokio::test]
    async fn session_picker_filters_previews_and_resumes() {
        let mut app = test_app().await;
        let other_id = new_session_id();
        let log = app
            .session_store
            .create(&other_id, &app.cwd, "conn", "model-x")
            .unwrap();
        let user = SessionEvent::UserMessage {
            turn: 1,
            text: "refactor parser".to_owned(),
            timestamp: unix_seconds(),
        };
        log.append(&user).unwrap();
        let assistant = SessionEvent::AssistantMessage {
            turn: 1,
            message: Message {
                role: MessageRole::Assistant,
                content: vec![ContentBlock::Text {
                    text: "done refactor".to_owned(),
                }],
            },
            reasoning: None,
            interrupted: false,
        };
        log.append(&assistant).unwrap();
        app.open_sessions().unwrap();
        assert_eq!(app.page, Page::Sessions);
        app.session_append_query("refactor");
        assert_eq!(app.session_browser.filtered.len(), 1);
        let preview = app.session_browser.preview.as_ref().unwrap();
        assert!(
            preview
                .messages
                .iter()
                .any(|message| message.text.contains("done refactor"))
        );
        render_test_app(&app, 120, 36);
        assert!(
            app.hit_regions
                .borrow()
                .iter()
                .any(|region| matches!(region.action, ClickAction::SessionSelect(0)))
        );
        app.sessions_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap();
        assert_eq!(app.page, Page::Chat);
        assert_eq!(app.session.id, other_id);
        assert_eq!(app.session_state.history.len(), 2);
        app.open_sessions().unwrap();
        app.sessions_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE))
            .unwrap();
        assert_eq!(app.page, Page::Chat);
    }

    #[tokio::test]
    async fn mouse_selection_covers_header_footer_and_clickable_rows() {
        let mut app = test_app().await;
        render_test_app(&app, 100, 30);
        app.mouse(MouseInput {
            kind: MouseKind::Down(MouseButton::Left),
            column: 1,
            row: 0,
            modifiers: KeyModifiers::NONE,
        });
        app.mouse(MouseInput {
            kind: MouseKind::Drag(MouseButton::Left),
            column: 40,
            row: 29,
            modifiers: KeyModifiers::NONE,
        });
        let selected = app.selection_text().unwrap();
        assert!(selected.contains("AccordCode"));
        assert!(selected.contains("auto mode on"));

        let mut app = test_app().await;
        app.input.set("/".to_owned());
        render_test_app(&app, 100, 30);
        let (column, row) = app
            .hit_regions
            .borrow()
            .iter()
            .find(|region| matches!(&region.action, ClickAction::PaletteCommand(name) if name == "/help"))
            .map(|region| (region.rect.x + 2, region.rect.y))
            .unwrap();
        app.mouse(MouseInput {
            kind: MouseKind::Down(MouseButton::Left),
            column,
            row,
            modifiers: KeyModifiers::NONE,
        });
        app.mouse(MouseInput {
            kind: MouseKind::Drag(MouseButton::Left),
            column: column + 8,
            row,
            modifiers: KeyModifiers::NONE,
        });
        let selected = app.selection_text().unwrap();
        assert!(selected.contains("/help"));
        app.mouse(MouseInput {
            kind: MouseKind::Up(MouseButton::Left),
            column: column + 8,
            row,
            modifiers: KeyModifiers::NONE,
        });
        assert!(!app.help_open);
        assert!(app.selection.is_some());
        render_test_app(&app, 100, 30);
        click_action(
            &mut app,
            |action| matches!(action, ClickAction::PaletteCommand(name) if name == "/help"),
        );
        assert!(app.help_open);
    }

    #[tokio::test]
    #[cfg(feature = "council")]
    async fn council_is_separate_screen_with_its_own_mode_cycle() {
        let mut app = test_app().await;
        app.execute_chat_command_args("/council", "").unwrap();
        assert_eq!(app.page, Page::Council);
        assert_eq!(app.mode, AccessMode::Auto);
        for expected in [AccessMode::Write, AccessMode::Plan, AccessMode::Auto] {
            app.council_key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT))
                .unwrap();
            assert_eq!(app.mode, expected);
            assert_eq!(app.page, Page::Council);
        }
        app.council_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE))
            .unwrap();
        assert_eq!(app.page, Page::Chat);
        // Typing /council in chat opens Council; typing it again exits back to chat.
        app.execute_chat_command_args("/council", "").unwrap();
        assert_eq!(app.page, Page::Council);
        app.council_input.set("/council".to_owned());
        app.council_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap();
        assert_eq!(app.page, Page::Chat);
        assert!(app.council_input.is_empty());
        for expected in [AccessMode::Write, AccessMode::Plan, AccessMode::Auto] {
            app.chat_key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT))
                .unwrap();
            assert_eq!(app.mode, expected);
            assert_eq!(app.page, Page::Chat);
        }
    }

    #[tokio::test]
    async fn council_transcript_shows_reasoning_and_collapsible_tools() {
        let mut app = test_app().await;
        app.session_state.transcript.push(TranscriptEntry {
            turn: 1,
            kind: TranscriptKind::Council {
                role: "planner".to_owned(),
                phase: "planner".to_owned(),
                status: "completed".to_owned(),
                text: r#"{"steps":["Create file"],"files_to_touch":["main.rs"],"risks":["Tests"]}"#
                    .to_owned(),
                reasoning: "planning thought".to_owned(),
                tools: vec![CouncilToolTrace {
                    id: "c1".to_owned(),
                    name: "read_file".to_owned(),
                    description: "main.rs".to_owned(),
                    output: "fn main() {}".to_owned(),
                    is_error: false,
                }],
                metrics: None,
            },
        });
        let rendered = rendered_text(&app, 100);
        assert!(rendered.contains("Planner · planner · completed"));
        assert!(rendered.contains("▾ thinking · "));
        assert!(rendered.contains("planning thought"));
        assert!(rendered.contains("▸ steps · 1 tool call"));
        assert!(rendered.contains("Steps"));
        assert!(!rendered.contains("fn main() {}"));
        assert!(!rendered.contains("\"files_to_touch\""));
        render_test_app(&app, 100, 36);
        click_action(&mut app, |action| {
            matches!(
                action,
                ClickAction::Toggle(CollapseKey::CouncilChatTools(0))
            )
        });
        let rendered = rendered_text(&app, 100);
        assert!(rendered.contains("fn main() {}"));
        render_test_app(&app, 100, 36);
        click_action(&mut app, |action| {
            matches!(
                action,
                ClickAction::Toggle(CollapseKey::CouncilChatReasoning(0))
            )
        });
        let rendered = rendered_text(&app, 100);
        assert!(!rendered.contains("planning thought"));
        assert!(rendered.contains("▸ thinking · "));
    }

    #[tokio::test]
    async fn reasoning_headers_do_not_invent_token_counts() {
        let mut app = test_app().await;
        app.session_state.transcript.push(TranscriptEntry {
            turn: 1,
            kind: TranscriptKind::Assistant {
                text: "answer".to_owned(),
                reasoning: Some("a".repeat(10_000)),
                tool_calls: Vec::new(),
                interrupted: false,
                metrics: None,
            },
        });
        let rendered = rendered_text(&app, 120);
        assert!(rendered.contains("1 thought"));
        assert!(!rendered.contains("2500 tok"));
        assert!(!rendered.contains("~2.5k"));
    }

    #[test]
    fn relative_time_and_fuzzy_matching_work() {
        assert!(fuzzy_subsequence("g61", "gpt-6.1-sol"));
        assert!(fuzzy_subsequence("luna", "gpt-6-luna"));
        assert!(!fuzzy_subsequence("xyz", "gpt-6.1-sol"));
        let now = 1_797_749_000;
        assert_eq!(format_relative_time(now - 30, now), "just now");
        assert_eq!(format_relative_time(now - 120, now), "2m ago");
        assert_eq!(format_relative_time(now - 7200, now), "2h ago");
        assert_eq!(format_relative_time(now - 90_000, now), "yesterday");
    }
    #[tokio::test]
    async fn council_output_explains_cancelled_run_and_shows_last_plan() {
        let mut app = test_app().await;
        app.page = Page::Council;
        app.council_view = CouncilView {
            phases: vec![
                PhaseView {
                    role: "planner".to_owned(),
                    phase: "planner".to_owned(),
                    model: "model".to_owned(),
                    status: "completed".to_owned(),
                    text: r#"{"steps":["Plan step"],"files_to_touch":["a.txt"],"risks":[]}"#
                        .to_owned(),
                    ..Default::default()
                },
                PhaseView {
                    role: "critic".to_owned(),
                    phase: "critic".to_owned(),
                    model: "model".to_owned(),
                    status: "cancelled".to_owned(),
                    text: "Operation cancelled".to_owned(),
                    ..Default::default()
                },
            ],
            current: Some(1),
            diff: String::new(),
            report: "Council report · auto mode · spent 10 tokens".to_owned(),
            running: false,
            ok: false,
            task: "Install tailscale".to_owned(),
        };
        let screen = rendered_screen(&app, 120, 44);
        for needle in [
            "Council stopped during Critic",
            "No files changed",
            "Last completed output",
            "Plan step",
            "Report",
        ] {
            assert!(screen.contains(needle), "missing {needle} in:\n{screen}");
        }
        assert!(!screen.contains("Final output"));
        app.council_key(KeyEvent::new(KeyCode::PageDown, KeyModifiers::NONE))
            .unwrap();
        assert_eq!(app.council_output_scroll, 12);
    }

    #[tokio::test]
    async fn incomplete_snapshot_warns_about_rewind() {
        let mut app = test_app().await;
        app.cwd = Path::new(&app.cwd)
            .join("missing-workspace")
            .to_string_lossy()
            .into_owned();
        app.snapshot_for_turn(1);
        let text = rendered_text(&app, 120);
        assert!(text.contains("snapshot is incomplete"), "{text}");
        assert!(text.contains("rewind may not restore"), "{text}");
    }

    #[tokio::test]
    async fn usage_distinguishes_reported_and_estimated_tokens() {
        let mut app = test_app().await;
        app.session_state.metrics.push(ResponseMetrics {
            input_tokens: 120,
            output_tokens: 40,
            reasoning_tokens: Some(17),
            model: "test".into(),
            ..Default::default()
        });
        app.session_state.metrics.push(ResponseMetrics {
            input_tokens: 50,
            output_tokens: 10,
            model: "test".into(),
            estimated: true,
            cost_usd: Some(999.99),
            ..Default::default()
        });
        app.execute_chat_command_args("/cost", "").unwrap();
        let text = rendered_text(&app, 120);
        assert!(
            text.contains("Reasoning: 17 (included in output; reported for 1/2 requests)"),
            "{text}"
        );
        assert!(
            text.contains("Provider reported: 1 requests · in 120 · out 40"),
            "{text}"
        );
        assert!(
            text.contains("Token usage unavailable for 1 requests"),
            "{text}"
        );
        assert!(!text.contains("in 50 · out 10"), "{text}");
        assert!(!text.contains("999.99"), "{text}");
        app.execute_chat_command_args("/context", "").unwrap();
        let text = rendered_text(&app, 120);
        assert!(text.contains("Context: unavailable"), "{text}");
    }

    fn install_test_connection(app: &App) {
        let path = Path::new(&app.cwd).join("connections.json");
        let mut document =
            serde_json::json!({"version": 1, "connections": [], "pending_cleanup": []});
        document["connections"] = serde_json::json!([{
            "id": "test", "name": "Test", "base_url": "http://127.0.0.1:1/v1",
            "protocol": "open_ai_chat_completions", "auth": {"type": "api_key", "data": "fake"},
            "model_ids": ["test-model"], "model_cache": {"models": [{"id": "test-model", "context_window": 10000}], "fetched_at": 0}
        }]);
        document["selected_connection"] = serde_json::json!("test");
        std::fs::write(&path, serde_json::to_vec(&document).unwrap()).unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    }

    #[tokio::test]
    async fn invalid_queue_edit_keeps_text_for_correction() {
        let mut app = test_app().await;
        app.queued_messages.push_back("original".into());
        let edit = "/queue replace 2 исправить\nвторую строку";
        app.input.set(edit.into());
        assert!(
            app.chat_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
                .is_err()
        );
        assert_eq!(app.input.text(), edit);
        assert_eq!(app.queued_messages[0], "original");
    }

    #[tokio::test]
    async fn invalid_queue_prompt_preserves_order_draft_and_history() {
        let mut app = test_app().await;
        install_test_connection(&app);
        for invalid in ["/agent scout", "/review --pr invalid"] {
            app.queued_messages = VecDeque::from([invalid.to_owned(), "next".into()]);
            app.input.set("draft".into());
            let before = app.queued_messages.clone();
            assert!(app.send().is_err());
            assert_eq!(app.queued_messages, before);
            assert_eq!(app.input.text(), "draft");
            assert!(app.input_history.is_empty());
            assert!(app.pending.is_none());
        }
    }

    #[tokio::test]
    async fn metrics_click_preserves_draft_behind_history() {
        let mut app = test_app().await;
        for action in [ClickAction::OpenContext, ClickAction::OpenCost] {
            app.input_history = vec!["previous".into()];
            app.input.set("saved draft".into());
            app.history_previous();
            app.handle_click(action);
            app.history_next();
            assert_eq!(app.input.text(), "saved draft");
        }
    }

    #[tokio::test]
    async fn clicking_context_opens_reported_usage() {
        let mut app = test_app().await;
        install_test_connection(&app);
        app.session_state.apply(&SessionEvent::UsageRecord {
            turn: 1,
            metrics: ResponseMetrics {
                connection_id: Some("test".into()),
                model: "test-model".into(),
                role: "assistant".into(),
                input_tokens: 1234,
                output_tokens: 56,
                cached_input_tokens: 500,
                reasoning_tokens: Some(21),
                measurements_v1: true,
                observed_ttft_ms: Some(150),
                ..Default::default()
            },
        });
        app.input.set("черновик".into());
        for width in [32, 40, 60, 80, 120, 160] {
            let screen = rendered_screen(&app, width, 30);
            assert!(screen.contains("ctx 1290"), "{screen}");
            assert!(
                app.hit_regions
                    .borrow()
                    .iter()
                    .any(|r| matches!(r.action, ClickAction::OpenContext))
            );
        }
        click_action(&mut app, |action| {
            matches!(action, ClickAction::OpenContext)
        });
        let text = rendered_text(&app, 160);
        assert!(text.contains("1290"), "{text}");
        assert!(text.contains("input 1234"), "{text}");
        assert!(text.contains("output 56"), "{text}");
        assert!(text.contains("reasoning 21 (included in output)"), "{text}");
        assert!(text.contains("cache read 500"), "{text}");
        assert!(text.contains("TTFT"), "{text}");
        assert_eq!(app.input.text(), "черновик");
        app.session_state.apply(&SessionEvent::UsageRecord {
            turn: 2,
            metrics: ResponseMetrics {
                connection_id: Some("test".into()),
                model: "test-model".into(),
                role: "assistant".into(),
                estimated: true,
                input_tokens: 100,
                output_tokens: 12,
                ..Default::default()
            },
        });
        assert!(rendered_screen(&app, 40, 24).contains("ctx —"));
        app.execute_chat_command_args("/context", "").unwrap();
        assert!(rendered_text(&app, 120).contains("Context: unavailable"));
    }

    #[tokio::test]
    async fn footer_shows_session_spend_and_status_reports_it() {
        let mut app = test_app().await;
        let mut metrics = ResponseMetrics::new(
            1000,
            500,
            1_000_000,
            500_000,
            50.0,
            "deepseek-flash".to_owned(),
            "assistant".to_owned(),
            Some(0.45),
            false,
        );
        metrics.measurements_v1 = true;
        metrics.calculated_cost_usd = Some(0.45);
        app.session_state.metrics.push(metrics.clone());
        let footer = app
            .footer_summaries()
            .into_iter()
            .map(|line| line_plain(&line))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(!footer.contains('$'), "{footer}");
        app.execute_chat_command_args("/status", "").unwrap();
        let status = rendered_text(&app, 120);
        assert!(
            status.contains("Calculated session cost: $0.4500"),
            "{status}"
        );
        assert!(status.contains("1 requests"), "{status}");
    }

    #[test]
    fn footer_cost_requires_provider_prices_and_complete_usage() {
        let mut profile: ConnectionProfile = serde_json::from_value(serde_json::json!({
            "id": "test", "name": "Test", "base_url": "https://example.com",
            "protocol": "open_ai_chat_completions", "auth": {"type": "api_key", "data": "test"},
            "model_ids": ["test-model"], "model_cache": {"models": [{"id": "test-model"}], "fetched_at": 0}
        })).unwrap();
        let metrics = vec![ResponseMetrics {
            model: "test-model".to_owned(),
            cost_usd: Some(0.0),
            measurements_v1: true,
            calculated_cost_usd: Some(0.0),
            ..Default::default()
        }];
        let prices = std::collections::BTreeMap::new();
        assert_eq!(footer_cost(&profile, &metrics, &prices), None);
        let model = &mut profile.model_cache.as_mut().unwrap().models[0];
        model.price_in = Some(0.0);
        assert_eq!(footer_cost(&profile, &metrics, &prices), None);
        profile.model_cache.as_mut().unwrap().models[0].price_out = Some(0.0);
        assert_eq!(footer_cost(&profile, &[], &prices), None);
        assert_eq!(
            footer_cost(&profile, &metrics, &prices).as_deref(),
            Some("calc $0.0000")
        );
        let unknown = vec![ResponseMetrics {
            model: "test-model".to_owned(),
            ..Default::default()
        }];
        assert_eq!(footer_cost(&profile, &unknown, &prices), None);
        let other_model = vec![ResponseMetrics {
            model: "other".to_owned(),
            cost_usd: Some(1.0),
            ..Default::default()
        }];
        assert_eq!(footer_cost(&profile, &other_model, &prices), None);
    }

    #[tokio::test]
    async fn session_preview_shows_spend_and_council_phases() {
        let mut app = test_app().await;
        let other_id = new_session_id();
        let log = app
            .session_store
            .create(&other_id, &app.cwd, "conn", "deepseek-flash")
            .unwrap();
        let user = SessionEvent::UserMessage {
            turn: 1,
            text: "[arena] fix parser".to_owned(),
            timestamp: unix_seconds(),
        };
        log.append(&user).unwrap();
        let usage = SessionEvent::UsageRecord {
            turn: 1,
            metrics: {
                let mut metrics = ResponseMetrics::new(
                    1000,
                    500,
                    1000,
                    500,
                    10.0,
                    "deepseek-flash".to_owned(),
                    "planner".to_owned(),
                    Some(0.0015),
                    false,
                );
                metrics.measurements_v1 = true;
                metrics.calculated_cost_usd = Some(0.0015);
                metrics
            },
        };
        log.append(&usage).unwrap();
        let plan = SessionEvent::CouncilPhase {
            turn: 1,
            role: "planner".to_owned(),
            model: "deepseek-flash".to_owned(),
            phase: "planner".to_owned(),
            status: "completed".to_owned(),
            text: r#"{"steps":["Fix parser"],"files_to_touch":["src/lib.rs"],"risks":[]}"#
                .to_owned(),
            budget_spent: 1500,
            reasoning: String::new(),
            tools: Vec::new(),
            metrics: None,
        };
        log.append(&plan).unwrap();
        let critic = SessionEvent::CouncilPhase {
            turn: 1,
            role: "critic".to_owned(),
            model: "deepseek-flash".to_owned(),
            phase: "critic".to_owned(),
            status: "completed".to_owned(),
            text: "APPROVE".to_owned(),
            budget_spent: 1500,
            reasoning: String::new(),
            tools: Vec::new(),
            metrics: None,
        };
        log.append(&critic).unwrap();
        app.open_sessions().unwrap();
        let screen = rendered_screen(&app, 120, 40);
        for needle in [
            "Council",
            "Tokens",
            "Calculated cost",
            "$0.0015",
            "Planner",
            "Fix parser",
        ] {
            assert!(screen.contains(needle), "missing {needle} in:\n{screen}");
        }
    }
}

#[cfg(test)]
mod attachment_render_tests {
    use super::*;

    #[test]
    fn sent_images_hide_paths_and_keep_numbering() {
        let mut count = 0;
        let tokens = attachment_tokens(
            "Look [image:/private/photo.png] and [image:/tmp/test.jpg]",
            &mut count,
        );
        assert_eq!(
            tokens.iter().map(|(ch, _)| ch).collect::<String>(),
            "Look @image1.png and @image2.jpg"
        );
        assert_eq!(count, 2);
        assert_eq!(tokens[5].1.fg, Some(Color::Rgb(255, 166, 77)));
    }

    #[test]
    fn unfinished_image_marker_stays_visible() {
        let tokens = attachment_tokens("[image:unfinished", &mut 0);
        assert_eq!(
            tokens.iter().map(|(ch, _)| ch).collect::<String>(),
            "[image:unfinished"
        );
    }
}
