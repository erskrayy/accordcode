use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

use accordcode_connections::SecretToolStore;
use accordcode_domain::{
    AccordError, Cancellation, ContentBlock, ErrorKind, Message, MessageRole, ModelRef, Result,
};
use accordcode_gateway::HttpModelTransport;
use serde_json::{Value, json};

use crate::{
    agent::{self, AgentEvent, AgentRun, Budget, PermissionPolicy},
    config::{AppConfig, ConfigStore, RoleConfig},
    session::{
        CouncilToolTrace, ResponseMetrics, SessionEvent, SessionLog, human_tokens,
        truncate_trace_output,
    },
    tools::TodoItem,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CouncilMode {
    Auto,
    Write,
    Plan,
}

#[derive(Debug)]
pub enum CouncilEvent {
    PhaseStart {
        role: String,
        phase: String,
        model: String,
        read_only: bool,
    },
    Agent {
        event: AgentEvent,
    },
    PhaseDone {
        role: String,
        phase: String,
        status: String,
        text: String,
        reasoning: String,
        metrics: Option<ResponseMetrics>,
    },
    Diff {
        text: String,
    },
    Finished {
        ok: bool,
        interrupted: bool,
        report: String,
    },
}

#[derive(Clone, Debug, Default)]
pub struct RoleReport {
    pub model: String,
    pub phases: usize,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cost_usd: Option<f64>,
    pub last_metrics: Option<ResponseMetrics>,
}

pub struct CouncilRequest {
    pub task: String,
    pub cwd: PathBuf,
    pub main_model: ModelRef,
    pub roles: Vec<RoleConfig>,
    pub config: AppConfig,
    pub config_store: Option<Arc<ConfigStore>>,
    pub session: Option<Arc<SessionLog>>,
    pub turn: u64,
    pub budget: Arc<Mutex<Budget>>,
    pub whole_cancel: Cancellation,
    pub phase_cancel: Arc<Mutex<Option<Cancellation>>>,
    pub no_review: bool,
    pub mode: CouncilMode,
    pub permission_policy: PermissionPolicy,
}

pub struct CouncilSummary {
    pub ok: bool,
    pub interrupted: bool,
    pub report: String,
}

pub async fn run_council(
    transport: &HttpModelTransport<SecretToolStore>,
    request: CouncilRequest,
    emit: &mut (dyn FnMut(CouncilEvent) -> Result<()> + Send),
) -> Result<CouncilSummary> {
    if request.task.trim().is_empty() {
        return Err(AccordError::invalid("Council task must not be empty"));
    }
    let mut reports: BTreeMap<String, RoleReport> = BTreeMap::new();
    let mut final_text = String::new();
    let mut interrupted = false;
    let mut ok = true;

    // Phase 1: Planner
    let planner_prompt = format!(
        "Task: {}\nWorking directory: {}\nInspect the repository with read-only tools if needed, then return ONLY a JSON object with keys: steps (array of strings), files_to_touch (array of strings), risks (array of strings).",
        request.task,
        request.cwd.display()
    );
    let planner_system = "You are the Planner in an AccordCode Council. Produce a concrete implementation plan as JSON only. Keep JSON keys in English, but write plan values in the language of the Task. Do not edit files. Keep exploration minimal: use only a few targeted read-only calls, never scan the whole home directory with broad recursive glob/grep, and return the JSON plan promptly. If the task is unclear or tiny, return a short generic plan immediately.".to_owned();
    let planner = match run_phase(
        transport,
        &request,
        "planner",
        "planner",
        planner_system,
        planner_prompt,
        true,
        Some(vec![
            "read_file".to_owned(),
            "glob".to_owned(),
            "grep".to_owned(),
            "todo_write".to_owned(),
        ]),
        emit,
        &mut reports,
    )
    .await
    {
        Ok(result) => result,
        Err(_error) if request.whole_cancel.is_cancelled() => {
            let report = format_report(&reports, &request);
            emit(CouncilEvent::Finished {
                ok: false,
                interrupted: true,
                report: report.clone(),
            })?;
            return Ok(CouncilSummary {
                ok: false,
                interrupted: true,
                report,
            });
        }
        Err(error) => return Err(error),
    };
    if request.whole_cancel.is_cancelled() {
        interrupted = true;
        ok = false;
    }
    let _planner_cancelled = planner.cancelled;
    let mut plan_json = extract_plan_json(&planner.text);
    let mut plan_text = plan_json.to_string();

    if !interrupted && !budget_exhausted(&request) {
        // Phase 2: Critic
        let critic_prompt = format!(
            "Task: {}\nPlan JSON:\n{}\nReview the plan. First line must be exactly APPROVE if no blocking issue exists, or REVISE if a blocking issue exists. Give only concrete blocking issues or brief optional nits. Nits alone do not require revision.",
            request.task, plan_text
        );
        let critic_system = "You are the Critic in an AccordCode Council. Find concrete gaps and risks. First line exactly APPROVE or REVISE. Choose REVISE only for an actual blocking issue; label blocking and optional nit separately. Keep feedback concise, in the language of the Task. Do not edit files. Read-only tools only when the plan is insufficient.".to_owned();
        let critic = run_phase(
            transport,
            &request,
            "critic",
            "critic",
            critic_system,
            critic_prompt,
            true,
            Some(vec![
                "read_file".to_owned(),
                "glob".to_owned(),
                "grep".to_owned(),
            ]),
            emit,
            &mut reports,
        )
        .await?;
        if request.whole_cancel.is_cancelled() {
            interrupted = true;
            ok = false;
        }
        let needs_revision = !critic.cancelled && council_needs_revision(&critic.text, true);
        // One revision round, strictly capped.
        if needs_revision && !interrupted && !budget_exhausted(&request) {
            let revision_prompt = format!(
                "Task: {}\nCurrent plan JSON:\n{}\nCritic feedback:\n{}\nRevise the plan once. Return ONLY the updated JSON object with steps, files_to_touch and risks.",
                request.task, plan_text, critic.text
            );
            let revision_system = "You are the Planner revising a plan after critique. Return ONLY valid JSON with steps, files_to_touch and risks. Write plan values in the language of the Task. Do not edit files.".to_owned();
            let revision = run_phase(
                transport,
                &request,
                "planner",
                "revision",
                revision_system,
                revision_prompt,
                true,
                Some(vec![
                    "read_file".to_owned(),
                    "glob".to_owned(),
                    "grep".to_owned(),
                ]),
                emit,
                &mut reports,
            )
            .await?;
            if request.whole_cancel.is_cancelled() {
                interrupted = true;
                ok = false;
            } else if !revision.cancelled && !revision.text.trim().is_empty() {
                plan_json = extract_plan_json(&revision.text);
                plan_text = plan_json.to_string();
            }
        }
    }

    // Phase 3: Implementer (real tools, edits files in cwd)
    if request.mode == CouncilMode::Plan {
        final_text = plan_text.clone();
    }
    let run_implementer =
        request.mode != CouncilMode::Plan && !interrupted && !budget_exhausted(&request);
    let before_files = run_implementer.then(|| snapshot_files(&request.cwd));
    let mut after_files: Option<BTreeMap<String, String>> = None;
    let mut diff = String::new();
    let mut implementer_text = String::new();
    if run_implementer {
        let implementer_prompt = format!(
            "Task: {}\nApproved plan JSON:\n{}\nWorking directory: {}\nImplement this task now. Use the available tools to inspect the repository and actually create or modify the necessary files. Do not only describe changes. Verify the result, then give a short summary in the language of the Task.",
            request.task,
            plan_text,
            request.cwd.display()
        );
        let implementer_system = match request.mode {
            CouncilMode::Write => "You are the Implementer in an AccordCode Council. Write mode is active: modify files with edit_file, apply_patch or write_file, and use delete_file or move_file when needed (read_file, glob, grep and todo_write are also available). Shell commands (bash) are disabled; never call bash. Make targeted edits, verify what you can statically, and summarize what changed in the language of the Task.".to_owned(),
            _ => "You are the Implementer in an AccordCode Council. You have tools and must really edit files to complete the task. Make targeted edits, run verification commands, and summarize what changed in the language of the Task.".to_owned(),
        };
        let implementer_tools = if request.mode == CouncilMode::Write {
            Some(write_mode_tools())
        } else {
            None
        };
        let implementer = run_phase(
            transport,
            &request,
            "implementer",
            "implementer",
            implementer_system,
            implementer_prompt,
            false,
            implementer_tools,
            emit,
            &mut reports,
        )
        .await?;
        implementer_text = implementer.text.clone();
        final_text = implementer_text.clone();
        if request.whole_cancel.is_cancelled() {
            interrupted = true;
            ok = false;
        }
        if let Some(before) = &before_files {
            let after = snapshot_files(&request.cwd);
            diff = diff_trees(before, &after, &request.cwd);
            after_files = Some(after);
            if !diff.trim().is_empty() {
                if let Some(session) = &request.session {
                    let _ = session.append(&SessionEvent::ToolResult {
                        turn: request.turn,
                        id: "council-diff".to_owned(),
                        name: "council_diff".to_owned(),
                        output: format!("{} changed lines", diff.lines().count()),
                        is_error: false,
                        diff: Some(diff.clone()),
                        duration_ms: None,
                    });
                }
                emit(CouncilEvent::Diff { text: diff.clone() })?;
            }
        }
    }

    // Phase 4: Reviewer (sees diff; only blocking) and one fix round.
    if request.mode != CouncilMode::Plan
        && !request.no_review
        && !interrupted
        && !budget_exhausted(&request)
    {
        let reviewer_prompt = format!(
            "Task: {}\nPlan JSON:\n{}\nImplementer summary:\n{}\nCurrent diff:\n{}\nReview the implementation. First line must be exactly APPROVE if no blocking issue exists, or REVISE if a blocking issue exists. Report only concrete blocking issues, briefly, in the language of the Task.",
            request.task, plan_text, implementer_text, diff
        );
        let reviewer_system = "You are the Reviewer in an AccordCode Council. Check correctness against the task and plan. Ignore nits. Report only blocking issues, or APPROVE. Do not edit files. Use read-only tools only for targeted checks and answer promptly.".to_owned();
        let reviewer = run_phase(
            transport,
            &request,
            "reviewer",
            "reviewer",
            reviewer_system,
            reviewer_prompt,
            true,
            Some(vec![
                "read_file".to_owned(),
                "glob".to_owned(),
                "grep".to_owned(),
            ]),
            emit,
            &mut reports,
        )
        .await?;
        if request.whole_cancel.is_cancelled() {
            interrupted = true;
            ok = false;
        }
        let needs_fix = !reviewer.cancelled && council_needs_revision(&reviewer.text, false);
        if needs_fix && !interrupted && !budget_exhausted(&request) {
            let fix_prompt = format!(
                "Task: {}\nBlocking review findings:\n{}\nDiff so far:\n{}\nFix only these blocking issues using tools. Make targeted edits and verify, then summarize.",
                request.task, reviewer.text, diff
            );
            let fix_system = match request.mode {
                CouncilMode::Write => "You are the Fixer in an AccordCode Council. Write mode is active: address only the blocking review findings with edit_file, apply_patch, write_file, delete_file or move_file (read_file, glob, grep and todo_write are also available); shell commands (bash) are disabled. Do not change unrelated behavior. Summarize in the language of the Task.".to_owned(),
                _ => "You are the Fixer in an AccordCode Council. Address only the blocking review findings by editing files with tools. Do not change unrelated behavior. Summarize in the language of the Task.".to_owned(),
            };
            let fixer_tools = if request.mode == CouncilMode::Write {
                Some(write_mode_tools())
            } else {
                None
            };
            let fixer = run_phase(
                transport,
                &request,
                "fixer",
                "fix",
                fix_system,
                fix_prompt,
                false,
                fixer_tools,
                emit,
                &mut reports,
            )
            .await?;
            if request.whole_cancel.is_cancelled() {
                interrupted = true;
                ok = false;
            } else if !fixer.cancelled && !fixer.text.trim().is_empty() {
                final_text = fixer.text;
            }
            if let Some(after) = &after_files {
                let final_after = snapshot_files(&request.cwd);
                let fix_diff = diff_trees(after, &final_after, &request.cwd);
                if !fix_diff.trim().is_empty() {
                    emit(CouncilEvent::Diff { text: fix_diff })?;
                }
            }
        }
    }

    if budget_exhausted(&request) {
        ok = false;
        emit(CouncilEvent::Agent {
            event: AgentEvent::Notice {
                text: "Council budget exhausted; stopping with a per-role report.".to_owned(),
                tone: crate::tui_theme::Tone::Warning,
            },
        })?;
    }
    let report = format_report(&reports, &request);
    emit(CouncilEvent::Finished {
        ok: ok && !interrupted,
        interrupted,
        report: report.clone(),
    })?;
    let _ = final_text;
    Ok(CouncilSummary {
        ok: ok && !interrupted,
        interrupted,
        report,
    })
}

pub(crate) fn write_mode_tools() -> Vec<String> {
    [
        "read_file",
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
    .collect()
}

fn budget_exhausted(request: &CouncilRequest) -> bool {
    request.budget.lock().unwrap().exceeded()
}

struct PhaseResult {
    text: String,
    cancelled: bool,
}

#[allow(clippy::too_many_arguments)]
async fn run_phase(
    transport: &HttpModelTransport<SecretToolStore>,
    request: &CouncilRequest,
    role: &str,
    phase: &str,
    system: String,
    prompt: String,
    read_only: bool,
    allowed_tools: Option<Vec<String>>,
    emit: &mut (dyn FnMut(CouncilEvent) -> Result<()> + Send),
    reports: &mut BTreeMap<String, RoleReport>,
) -> Result<PhaseResult> {
    let (model, temperature) = role_model(&request.roles, role, &request.main_model);
    let model_name = model.model_id.clone();
    emit(CouncilEvent::PhaseStart {
        role: role.to_owned(),
        phase: phase.to_owned(),
        model: model_name.clone(),
        read_only,
    })?;
    if let Some(session) = &request.session {
        let spent = request.budget.lock().unwrap().spent_tokens;
        let _ = session.append(&SessionEvent::CouncilPhase {
            turn: request.turn,
            role: role.to_owned(),
            model: model_name.clone(),
            phase: phase.to_owned(),
            status: "running".to_owned(),
            text: String::new(),
            budget_spent: spent,
            reasoning: String::new(),
            tools: Vec::new(),
            metrics: None,
        });
    }
    let phase_cancel = Cancellation::default();
    if let Ok(mut slot) = request.phase_cancel.lock() {
        *slot = Some(phase_cancel.clone());
    }
    let whole = request.whole_cancel.clone();
    let phase_for_bridge = phase_cancel.clone();
    let bridge = tokio::spawn(async move {
        while !phase_for_bridge.is_cancelled() {
            if whole.is_cancelled() {
                phase_for_bridge.cancel();
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    });
    let run = AgentRun {
        fallback_model: None,
        model: model.clone(),
        connection_id: model.connection_id.as_str().to_owned(),
        system,
        messages: vec![Message {
            role: MessageRole::User,
            content: vec![ContentBlock::Text { text: prompt }],
        }],
        cwd: request.cwd.clone(),
        role: role.to_owned(),
        turn: request.turn,
        read_only,
        allowed_tools,
        permission_policy: request.permission_policy,
        session: None,
        config: request.config.clone(),
        config_store: request.config_store.clone(),
        todos: Arc::new(Mutex::new(Vec::<TodoItem>::new())),
        budget: Arc::clone(&request.budget),
        max_output_tokens: 4096,
        timeout_ms: 180_000,
        max_iterations: if matches!(role, "implementer" | "fixer") {
            24
        } else {
            8
        },
        temperature: Some(temperature),
    };
    let mut trace: Vec<CouncilToolTrace> = Vec::new();
    let outcome = agent::run(transport, run, phase_cancel.clone(), &mut |event| {
        match &event {
            AgentEvent::ToolStart {
                id,
                name,
                description,
                ..
            } => trace.push(CouncilToolTrace {
                id: id.clone(),
                name: name.clone(),
                description: description.clone(),
                output: String::new(),
                is_error: false,
            }),
            AgentEvent::ToolResult {
                id,
                name,
                output,
                is_error,
                ..
            } => {
                if let Some(entry) = trace.iter_mut().rev().find(|entry| entry.id == *id) {
                    entry.output = truncate_trace_output(output);
                    entry.is_error = *is_error;
                } else {
                    trace.push(CouncilToolTrace {
                        id: id.clone(),
                        name: name.clone(),
                        description: String::new(),
                        output: truncate_trace_output(output),
                        is_error: *is_error,
                    });
                }
            }
            _ => {}
        }
        emit(CouncilEvent::Agent { event })
    })
    .await;
    bridge.abort();
    if let Ok(mut slot) = request.phase_cancel.lock() {
        *slot = None;
    }
    match outcome {
        Ok(result) => {
            let cancelled = result.interrupted || phase_cancel.is_cancelled();
            let mut metrics = None;
            for metric in &result.total_metrics {
                let entry = reports
                    .entry(role.to_owned())
                    .or_insert_with(|| RoleReport {
                        model: model_name.clone(),
                        ..RoleReport::default()
                    });
                entry.phases += 1;
                entry.input_tokens += metric.input_tokens;
                entry.output_tokens += metric.output_tokens;
                if let Some(cost) = metric.cost_usd {
                    *entry.cost_usd.get_or_insert(0.0) += cost;
                }
                if let Some(session) = &request.session {
                    let _ = session.append(&SessionEvent::UsageRecord {
                        turn: request.turn,
                        metrics: metric.clone(),
                    });
                }
                metrics = Some(metric.clone());
            }
            validate_planner_json(role, phase, &result.text);
            let status = if cancelled { "cancelled" } else { "completed" };
            if let Some(session) = &request.session {
                let spent = request.budget.lock().unwrap().spent_tokens;
                let _ = session.append(&SessionEvent::CouncilPhase {
                    turn: request.turn,
                    role: role.to_owned(),
                    model: model_name.clone(),
                    phase: phase.to_owned(),
                    status: status.to_owned(),
                    text: result.text.clone(),
                    budget_spent: spent,
                    reasoning: result.reasoning.clone(),
                    tools: trace.clone(),
                    metrics: metrics.clone(),
                });
            }
            emit(CouncilEvent::PhaseDone {
                role: role.to_owned(),
                phase: phase.to_owned(),
                status: status.to_owned(),
                text: result.text.clone(),
                reasoning: result.reasoning.clone(),
                metrics: metrics.clone(),
            })?;
            Ok(PhaseResult {
                text: result.text,
                cancelled,
            })
        }
        Err(error) => {
            let cancelled = error.kind == ErrorKind::Cancelled
                || phase_cancel.is_cancelled()
                || request.whole_cancel.is_cancelled();
            let status = if cancelled { "cancelled" } else { "failed" };
            if let Some(session) = &request.session {
                let spent = request.budget.lock().unwrap().spent_tokens;
                let _ = session.append(&SessionEvent::CouncilPhase {
                    turn: request.turn,
                    role: role.to_owned(),
                    model: model_name.clone(),
                    phase: phase.to_owned(),
                    status: status.to_owned(),
                    text: error.message.clone(),
                    budget_spent: spent,
                    reasoning: String::new(),
                    tools: trace.clone(),
                    metrics: None,
                });
            }
            emit(CouncilEvent::PhaseDone {
                role: role.to_owned(),
                phase: phase.to_owned(),
                status: status.to_owned(),
                text: error.message.clone(),
                reasoning: String::new(),
                metrics: None,
            })?;
            if cancelled {
                Ok(PhaseResult {
                    text: String::new(),
                    cancelled: true,
                })
            } else {
                Err(error)
            }
        }
    }
}

fn validate_planner_json(role: &str, phase: &str, text: &str) {
    if role == "planner" {
        let _ = (phase, extract_plan_json(text));
    }
}

fn role_model(roles: &[RoleConfig], role: &str, main: &ModelRef) -> (ModelRef, f32) {
    let config = roles
        .iter()
        .find(|entry| entry.name.eq_ignore_ascii_case(role))
        .or_else(|| roles.iter().find(|entry| entry.name == "planner"));
    let model = config
        .and_then(|entry| entry.model.clone())
        .unwrap_or_else(|| main.clone());
    let temperature = config.map_or(0.2, |entry| entry.temperature);
    (model, temperature)
}

/// Use the actual first-line verdict, not a quoted word in the explanation.
/// A contradictory explicitly blocking finding always wins. Unknown critic
/// verdicts keep the conservative revision path; reviewers only fix concrete
/// blocking instructions, never mere nits or a quoted example.
fn council_needs_revision(text: &str, critic: bool) -> bool {
    let verdict = text
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("")
        .trim_matches(|c: char| matches!(c, '*' | '#' | ':' | '`' | ' '))
        .to_ascii_uppercase();
    let blocking = text.lines().any(|line| {
        let line = line
            .trim()
            .trim_start_matches(['-', '*', '[', ' '])
            .to_ascii_lowercase();
        line.starts_with("blocking:")
            || line.starts_with("blocking]")
            || line.starts_with("severity: blocking")
            || line.starts_with("severity blocking")
    });
    if blocking || verdict == "REVISE" {
        return true;
    }
    if verdict == "APPROVE" {
        return false;
    }
    if critic {
        return true;
    }
    // Compatibility with old providers that prefix an explicit verdict.
    let first = verdict.split_whitespace().next().unwrap_or("");
    first.trim_end_matches(':') == "REVISE"
}

pub fn extract_plan_json(text: &str) -> Value {
    let trimmed = text.trim();
    // Decode one object at a time: model prose can contain braces before or
    // after the plan, so taking the outermost braces loses valid responses.
    let plan = trimmed.match_indices('{').find_map(|(start, _)| {
        serde_json::Deserializer::from_str(&trimmed[start..])
            .into_iter::<Value>()
            .next()
            .and_then(|result| result.ok())
            .filter(|value| {
                value.is_object()
                    && ["steps", "files_to_touch", "risks"]
                        .iter()
                        .any(|key| value.get(*key).is_some_and(Value::is_array))
            })
    });
    match plan {
        Some(value) => {
            let steps = value.get("steps").and_then(Value::as_array).cloned();
            let files = value
                .get("files_to_touch")
                .and_then(Value::as_array)
                .cloned();
            let risks = value.get("risks").and_then(Value::as_array).cloned();
            json!({
                "steps": steps.unwrap_or_default(),
                "files_to_touch": files.unwrap_or_default(),
                "risks": risks.unwrap_or_default(),
            })
        }
        _ => {
            let steps: Vec<Value> = trimmed
                .lines()
                .map(str::trim)
                .filter(|line| !line.is_empty())
                .map(|line| json!(line))
                .collect();
            json!({"steps": steps, "files_to_touch": [], "risks": []})
        }
    }
}

fn format_report(reports: &BTreeMap<String, RoleReport>, request: &CouncilRequest) -> String {
    let budget = request.budget.lock().unwrap();
    let mode = match request.mode {
        CouncilMode::Auto => "auto",
        CouncilMode::Write => "write",
        CouncilMode::Plan => "plan",
    };
    let mut lines = vec![format!(
        "Council report · {mode} mode · spent {} tokens{}",
        human_tokens(budget.spent_tokens),
        if budget.max_tokens.is_some() || budget.max_usd.is_some() {
            format!(
                " / budget {}{}{}",
                budget
                    .max_tokens
                    .map_or_else(String::new, |limit| format!("{} tok", human_tokens(limit))),
                if budget.max_tokens.is_some() && budget.max_usd.is_some() {
                    " · "
                } else {
                    ""
                },
                budget
                    .max_usd
                    .map_or_else(String::new, |limit| format!("${limit:.2}")),
            )
        } else {
            String::new()
        }
    )];
    if request.mode == CouncilMode::Plan {
        lines.push("Plan mode: stopped after planning; no files were changed.".to_owned());
    }
    if budget.spent_usd > 0.0 {
        lines.push(format!(
            "Cost: {}",
            crate::pricing::format_usd(budget.spent_usd)
        ));
    }
    for (role, report) in reports {
        lines.push(format!(
            "{} ({}): {} phase(s) · in {} · out {} · {} · {}",
            role,
            report.model,
            report.phases,
            human_tokens(report.input_tokens),
            human_tokens(report.output_tokens),
            report
                .cost_usd
                .map_or_else(|| "$?".to_owned(), crate::pricing::format_usd),
            report
                .last_metrics
                .as_ref()
                .map_or_else(String::new, ResponseMetrics::tps_text)
        ));
    }
    lines.join("\n")
}

const SKIP_DIRS: [&str; 7] = [
    ".git",
    "target",
    "node_modules",
    ".venv",
    "venv",
    ".idea",
    "dist",
];

fn snapshot_files(root: &Path) -> BTreeMap<String, String> {
    let mut files = BTreeMap::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(directory) = stack.pop() {
        let Ok(entries) = fs::read_dir(&directory) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().to_string();
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_dir() {
                if !SKIP_DIRS.contains(&name.as_str()) {
                    stack.push(path);
                }
            } else if file_type.is_file() {
                if files.len() >= 1000 {
                    continue;
                }
                let Ok(metadata) = entry.metadata() else {
                    continue;
                };
                if metadata.len() > 512 * 1024 {
                    continue;
                }
                let Ok(bytes) = fs::read(&path) else {
                    continue;
                };
                let Ok(text) = String::from_utf8(bytes) else {
                    continue;
                };
                if let Ok(relative) = path.strip_prefix(root) {
                    files.insert(relative.to_string_lossy().to_string(), text);
                }
            }
        }
    }
    files
}

fn diff_trees(
    before: &BTreeMap<String, String>,
    after: &BTreeMap<String, String>,
    root: &Path,
) -> String {
    let mut paths: BTreeMap<&String, ()> = BTreeMap::new();
    for path in before.keys().chain(after.keys()) {
        paths.insert(path, ());
    }
    let mut output = String::new();
    for path in paths.keys() {
        let old = before.get(*path).map(String::as_str);
        let new = after.get(*path).map(String::as_str);
        if old == new {
            continue;
        }
        let _ = root;
        output.push_str(&format!("diff --git a/{path} b/{path}\n"));
        match (old, new) {
            (None, Some(new)) => {
                for line in new.lines() {
                    output.push_str(&format!("+{line}\n"));
                }
            }
            (Some(old), None) => {
                for line in old.lines() {
                    output.push_str(&format!("-{line}\n"));
                }
            }
            (Some(old), Some(new)) => {
                output.push_str(&line_diff(old, new));
            }
            _ => {}
        }
    }
    output
}

fn line_diff(old: &str, new: &str) -> String {
    let old_lines: Vec<&str> = old.lines().collect();
    let new_lines: Vec<&str> = new.lines().collect();
    let mut prefix = 0;
    while prefix < old_lines.len()
        && prefix < new_lines.len()
        && old_lines[prefix] == new_lines[prefix]
    {
        prefix += 1;
    }
    let mut suffix = 0;
    while suffix < old_lines.len().saturating_sub(prefix)
        && suffix < new_lines.len().saturating_sub(prefix)
        && old_lines[old_lines.len() - 1 - suffix] == new_lines[new_lines.len() - 1 - suffix]
    {
        suffix += 1;
    }
    let mut out = format!(
        "@@ -{},{} +{},{} @@\n",
        prefix + 1,
        old_lines.len().saturating_sub(prefix + suffix),
        prefix + 1,
        new_lines.len().saturating_sub(prefix + suffix)
    );
    for line in &old_lines[prefix..old_lines.len() - suffix] {
        out.push_str(&format!("-{line}\n"));
    }
    for line in &new_lines[prefix..new_lines.len() - suffix] {
        out.push_str(&format!("+{line}\n"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn council_uses_explicit_verdict_and_blocking_findings() {
        assert!(!council_needs_revision(
            "APPROVE\nNit: don't use REVISE for this.",
            true
        ));
        assert!(council_needs_revision(
            "REVISE\nBlocking: missing file ownership check.",
            true
        ));
        assert!(council_needs_revision(
            "**APPROVE**\n- [blocking] dangerous path",
            false
        ));
        assert!(!council_needs_revision(
            "APPROVE\nNo blocking issues.",
            false
        ));
        assert!(council_needs_revision("Review omitted the verdict", true));
        assert!(!council_needs_revision(
            "No blocking issues, minor nit",
            false
        ));
    }

    #[test]
    fn plan_json_survives_prose_braces_and_fences() {
        let plan = extract_plan_json(
            "Context {placeholder}\n```json\n{\"steps\":[\"ship\"],\"risks\":[]}\n```\nDone {ok}",
        );
        assert_eq!(plan["steps"], json!(["ship"]));
        assert_eq!(plan["files_to_touch"], json!([]));
    }

    #[test]
    fn plan_json_preserves_plain_text_fallback() {
        let plan = extract_plan_json(" first step \n\n second step ");
        assert_eq!(plan["steps"], json!(["first step", "second step"]));
        assert_eq!(extract_plan_json("")["steps"], json!([]));
    }

    #[test]
    fn report_distinguishes_budget_from_actual_cost() {
        let budget = Arc::new(Mutex::new(Budget::parse("$10").unwrap()));
        let request = CouncilRequest {
            task: "test".into(),
            cwd: PathBuf::from("."),
            main_model: ModelRef {
                connection_id: "test".to_owned().try_into().unwrap(),
                model_id: "test".into(),
            },
            roles: vec![],
            config: AppConfig::default(),
            config_store: None,
            session: None,
            turn: 0,
            budget: budget.clone(),
            whole_cancel: Cancellation::default(),
            phase_cancel: Arc::new(Mutex::new(None)),
            no_review: false,
            mode: CouncilMode::Plan,
            permission_policy: PermissionPolicy::Auto,
        };
        let report = format_report(&BTreeMap::new(), &request);
        assert!(report.contains("budget $10.00"));
        assert!(!report.contains("Cost:"));
        budget.lock().unwrap().spent_usd = 0.25;
        let report = format_report(&BTreeMap::new(), &request);
        assert!(report.contains("budget $10.00"));
        assert!(report.contains("Cost: $0.2500"));
    }
}
