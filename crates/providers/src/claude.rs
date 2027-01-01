//! The unmodified local CLI in print mode. The bidirectional control envelopes
//! follow the published Claude Agent SDK (Python _internal/query.py and
//! _internal/permissions.py). Keep stdin open for the entire turn.
use std::collections::{HashMap, HashSet};

use serde_json::{Value, json};

use crate::protocol::{
    Action::{self, Emit, Send},
    Event, Failure, Protocol, Turn, safe_command, safe_id, safe_path,
};
use crate::{Progress, Status, ToolPhase, UsageScope};

// --resume can also resolve names and transcript paths. The desktop may
// only continue the exact identifier returned by this client's session.
pub(crate) fn valid_session(id: &str) -> bool {
    id.len() == 36
        && id.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_hexdigit(),
        })
}

#[derive(PartialEq)]
enum Phase {
    Ready,
    Initializing,
    Running,
    Done,
}

pub(crate) struct Claude {
    turn: Turn,
    phase: Phase,
    session: Option<String>,
    streamed_text: bool,
    sent_text: bool,
    error: Option<Failure>,
    tools: HashMap<String, String>,
    pending: HashMap<String, Value>,
    seen: HashSet<String>,
}

impl Claude {
    pub(crate) fn new(turn: Turn) -> Self {
        Self {
            turn,
            phase: Phase::Ready,
            session: None,
            streamed_text: false,
            sent_text: false,
            error: None,
            tools: HashMap::new(),
            pending: HashMap::new(),
            seen: HashSet::new(),
        }
    }

    // Never use an agent-authored description as the approval summary. Only
    // offer a decision for an operation we can identify without disclosing
    // file contents, arbitrary shell input, or MCP arguments.
    fn summary(&self, name: &str, input: &Value) -> Option<String> {
        match name {
            "Bash" => {
                let command = input["command"].as_str()?;
                if !safe_command(command)
                    || input.as_object()?.keys().any(|key| {
                        !matches!(
                            key.as_str(),
                            "command" | "description" | "timeout" | "run_in_background"
                        )
                    })
                    || !matches!(
                        input.get("run_in_background"),
                        None | Some(Value::Bool(false))
                    )
                {
                    return None;
                }
                Some(format!("Run once: {command}"))
            }
            "Read" | "Write" | "Edit" => {
                let path = safe_path(&self.turn.cwd, input["file_path"].as_str()?)?;
                Some(match name {
                    "Read" => format!("Read {path}"),
                    "Write" => format!(
                        "Create or overwrite {path} ({} bytes, contents hidden)",
                        input["content"].as_str()?.len()
                    ),
                    _ => {
                        let which = if input["replace_all"] == true {
                            "all matches"
                        } else {
                            "one match"
                        };
                        format!("Edit {path} ({which}, replacement hidden)")
                    }
                })
            }
            _ => None,
        }
    }

    fn request(&mut self, mut frame: Value) -> Result<Vec<Action>, Failure> {
        let id = identifier(&frame["request_id"])?;
        if self.seen.len() >= 4096 || !self.seen.insert(id.clone()) {
            return Err(Failure::Protocol);
        }
        let request = &mut frame["request"];
        if request["subtype"] != "can_use_tool" {
            return Ok(vec![Send(json!({"type":"control_response","response":{
                "subtype":"error", "request_id":id, "error":"Unsupported control request"
            }}))]);
        }
        let name = request["tool_name"]
            .as_str()
            .ok_or(Failure::Protocol)?
            .to_owned();
        let input = request["input"].take();
        if self.phase == Phase::Running
            && self.pending.len() < 32
            && let Some(summary) = self.summary(&name, &input)
        {
            self.pending.insert(id.clone(), input);
            Ok(vec![Emit(Event::Approval {
                id,
                tool: name,
                summary,
            })])
        } else {
            Ok(vec![decision(&id, None), status(Status::PermissionDenied)])
        }
    }

    fn message(&mut self, text: &Value, out: &mut Vec<Action>) {
        if let Some(text) = text.as_str().filter(|s| !s.is_empty()) {
            self.sent_text = true;
            out.push(Emit(Event::Message { text: text.into() }));
        }
    }

    fn blocks(&mut self, frame: &Value, out: &mut Vec<Action>) -> Result<(), Failure> {
        let assistant = frame["type"] == "assistant";
        if assistant && !frame["error"].is_null() {
            // Error messages can include provider diagnostics and credentials.
            self.error = Some(match frame["error"].as_str() {
                Some(
                    "authentication_failed" | "oauth_org_not_allowed" | "cloud_credential_error",
                ) => Failure::Authentication,
                _ => Failure::Provider,
            });
            return Ok(());
        }
        let context = &frame["context_usage"];
        if let (Some(used), Some(limit)) = (
            context["total_tokens"].as_u64(),
            context["raw_max_tokens"].as_u64(),
        ) {
            out.push(Emit(Event::Context { used, limit }));
            return Ok(());
        }
        let Some(blocks) = frame["message"]["content"].as_array() else {
            return Ok(());
        };
        for block in blocks {
            match block["type"].as_str() {
                Some("text") if assistant => {
                    // The CLI sends the complete block again after its deltas.
                    if !std::mem::take(&mut self.streamed_text) {
                        self.message(&block["text"], out);
                    }
                }
                Some("tool_use") if assistant => {
                    let id = identifier(&block["id"])?;
                    let name = identifier(&block["name"])?;
                    if self.tools.len() >= 1024
                        || self.tools.insert(id.clone(), name.clone()).is_some()
                    {
                        return Err(Failure::Protocol);
                    }
                    out.push(Emit(Event::Tool {
                        id,
                        name,
                        phase: ToolPhase::Started,
                    }));
                }
                Some("tool_result") if !assistant => {
                    let id = identifier(&block["tool_use_id"])?;
                    if let Some(name) = self.tools.remove(&id) {
                        let phase = if block["is_error"] == true {
                            ToolPhase::Failed
                        } else {
                            ToolPhase::Completed
                        };
                        out.push(Emit(Event::Tool { id, name, phase }));
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn result(&mut self, frame: &Value, out: &mut Vec<Action>) {
        let success =
            frame["subtype"] == "success" && frame["is_error"] == false && self.error.is_none();
        if success && !self.sent_text {
            self.message(&frame["result"], out);
        }
        let usage = &frame["usage"];
        if usage.is_object() {
            out.push(Emit(Event::Usage {
                scope: UsageScope::Turn,
                total: None,
                input: usage["input_tokens"].as_u64(),
                output: usage["output_tokens"].as_u64(),
                cached: usage["cache_read_input_tokens"].as_u64(),
                cache_write: usage["cache_creation_input_tokens"].as_u64(),
                reasoning: None,
                cost_usd: None,
            }));
        }
        // On resume this estimate can include earlier turns. Never combine
        // it with this turn's main-loop tokens as if it were a per-turn bill.
        if let Some(cost) = frame["total_cost_usd"].as_f64().filter(|c| *c >= 0.) {
            out.push(Emit(Event::Usage {
                scope: UsageScope::Session,
                total: None,
                input: None,
                output: None,
                cached: None,
                cache_write: None,
                reasoning: None,
                cost_usd: Some(cost),
            }));
        }
        if frame["permission_denials"]
            .as_array()
            .is_some_and(|a| !a.is_empty())
        {
            out.push(status(Status::PermissionDenied));
        }
        out.push(Action::CloseInput);
        out.push(if success {
            Action::Finish
        } else {
            Action::Fail(self.error.unwrap_or(Failure::Provider))
        });
    }
}

fn identifier(value: &Value) -> Result<String, Failure> {
    value
        .as_str()
        .filter(|s| safe_id(s))
        .map(str::to_owned)
        .ok_or(Failure::Protocol)
}

fn decision(id: &str, input: Option<Value>) -> Action {
    let response = match input {
        Some(original) => json!({"behavior":"allow", "updatedInput":original}),
        None => json!({"behavior":"deny", "message":"Permission denied by AccordCode"}),
    };
    Send(json!({"type":"control_response","response":{
        "subtype":"success","request_id":id,"response":response
    }}))
}

fn status(state: Status) -> Action {
    Emit(Event::Status { state })
}

impl Protocol for Claude {
    fn args(&self) -> Vec<String> {
        let mut args: Vec<String> = [
            "-p",
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--verbose",
            "--include-partial-messages",
            "--permission-prompt-tool",
            "stdio",
        ]
        .into_iter()
        .map(String::from)
        .collect();
        if let Some(model) = &self.turn.model {
            args.push(format!("--model={model}"));
        }
        if let Some(id) = &self.turn.resume {
            args.push(format!("--resume={id}"));
        }
        args
    }

    fn start(&mut self) -> Result<Vec<Action>, Failure> {
        if self.phase != Phase::Ready {
            return Err(Failure::Protocol);
        }
        self.phase = Phase::Initializing;
        Ok(vec![Send(
            json!({"type":"control_request","request_id":"init","request":{"subtype":"initialize"}}),
        )])
    }

    fn receive(&mut self, frame: Value) -> Result<Vec<Action>, Failure> {
        if matches!(self.phase, Phase::Ready | Phase::Done) {
            return Err(Failure::Protocol);
        }
        let mut out = Vec::new();
        let kind = frame["type"].as_str().ok_or(Failure::Protocol)?;
        let subtype = frame["subtype"].as_str().unwrap_or_default();
        if let Some(id) = frame.get("session_id")
            && let Some(current) = self.session.as_ref().or(self.turn.resume.as_ref())
            && frame["parent_tool_use_id"].is_null()
            && id != current
        {
            return Err(Failure::Protocol);
        }
        match kind {
            "control_response" => {
                if self.phase != Phase::Initializing || frame["response"]["request_id"] != "init" {
                    return Err(Failure::Protocol);
                }
                if frame["response"]["subtype"] != "success" {
                    return Err(Failure::Unsupported);
                }
                self.phase = Phase::Running;
                let prompt = std::mem::take(&mut self.turn.prompt);
                out.push(Send(
                    json!({"type":"user","session_id":"default","parent_tool_use_id":null,
                    "message":{"role":"user","content":prompt}}),
                ));
            }
            "control_request" => return self.request(frame),
            "control_cancel_request" => {
                let id = identifier(&frame["request_id"])?;
                if self.pending.remove(&id).is_some() {
                    out.push(Emit(Event::ApprovalClosed { id }));
                }
            }
            "auth_status" if !frame["error"].is_null() => return Err(Failure::Authentication),
            "system" if subtype == "init" => {
                let id = identifier(&frame["session_id"])?;
                if !valid_session(&id)
                    || self
                        .turn
                        .resume
                        .as_ref()
                        .is_some_and(|expected| expected != &id)
                {
                    return Err(Failure::Protocol);
                }
                if self.session.replace(id.clone()).is_none() {
                    out.push(Emit(Event::Session {
                        id,
                        resumed: self.turn.resume.is_some(),
                    }));
                    if let Some(current) = frame["model"]
                        .as_str()
                        .filter(|id| crate::catalog::safe_model(id))
                    {
                        out.push(Emit(Event::SessionOptions {
                            resume: true,
                            current_model: Some(current.into()),
                            model_choices: vec![],
                        }));
                    }
                    out.push(status(Status::Running));
                }
            }
            "system" if subtype == "api_retry" => {
                if let Some(attempt) = frame["attempt"]
                    .as_u64()
                    .and_then(|n| u32::try_from(n).ok())
                {
                    out.push(Emit(Event::Reconnect { attempt }));
                }
            }
            "system" if subtype == "permission_denied" => {
                out.push(status(Status::PermissionDenied))
            }
            "system"
                if matches!(
                    subtype,
                    "task_started" | "task_progress" | "task_notification" | "compact_boundary"
                ) =>
            {
                out.push(Emit(Event::Progress {
                    stage: match subtype {
                        "task_started" => Progress::TaskStarted,
                        "task_progress" => Progress::TaskProgress,
                        "task_notification" => Progress::TaskNotification,
                        _ => Progress::CompactBoundary,
                    },
                }));
            }
            "tool_progress" => out.push(Emit(Event::Progress {
                stage: Progress::Tool,
            })),
            "stream_event"
                if self.phase == Phase::Running
                    && frame["isReplay"] != true
                    && frame["parent_tool_use_id"].is_null() =>
            {
                let event = &frame["event"];
                match event["type"].as_str() {
                    Some("message_start") => self.streamed_text = false,
                    Some("content_block_delta") if event["delta"]["type"] == "text_delta" => {
                        self.streamed_text = true;
                        self.message(&event["delta"]["text"], &mut out);
                    }
                    _ => {}
                }
            }
            "user" | "assistant"
                if self.phase == Phase::Running
                    && frame["isReplay"] != true
                    && frame["parent_tool_use_id"].is_null() =>
            {
                self.blocks(&frame, &mut out)?;
            }
            "result" if self.phase == Phase::Running && self.pending.is_empty() => {
                self.phase = Phase::Done;
                self.result(&frame, &mut out)
            }
            "result" => return Err(Failure::Protocol),
            _ => {}
        }
        Ok(out)
    }

    fn decide(&mut self, id: &str, allow: bool) -> Result<Vec<Action>, Failure> {
        let input = self.pending.remove(id).ok_or(Failure::InvalidInput)?;
        Ok(vec![
            decision(id, allow.then_some(input)),
            Emit(Event::ApprovalClosed { id: id.into() }),
        ])
    }

    fn cancel(&mut self) -> Vec<Action> {
        self.phase = Phase::Done;
        let mut out = vec![Send(
            json!({"type":"control_request","request_id":"cancel","request":{"subtype":"interrupt"}}),
        )];
        out.extend(
            self.pending
                .drain()
                .map(|(id, _)| Emit(Event::ApprovalClosed { id })),
        );
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SESSION: &str = "b582f0dc-d533-4db0-a120-3bf4066ab5a7";

    fn client() -> Claude {
        let mut c = Claude::new(Turn {
            cwd: "/project".into(),
            prompt: "private prompt".into(),
            model: Some("sonnet".into()),
            resume: Some(SESSION.into()),
        });
        let args = c.args();
        assert!(!args.join(" ").contains("private prompt"));
        assert!(args.contains(&format!("--resume={SESSION}")));
        assert!(args.contains(&"--model=sonnet".into()));
        assert!(
            matches!(c.start().unwrap().as_slice(), [Send(v)] if v["request"]["subtype"] == "initialize")
        );
        let init = json!({"type":"control_response","response":{"subtype":"success","request_id":"init","response":{"account":{"email":"hidden"}}}});
        assert!(
            matches!(c.receive(init).unwrap().as_slice(), [Send(v)] if v["message"]["content"] == "private prompt")
        );
        c
    }

    fn request(id: &str, name: &str, input: Value) -> Value {
        json!({"type":"control_request","request_id":id,"request":{"subtype":"can_use_tool","tool_name":name,"input":input}})
    }

    #[test]
    fn approves_once_without_exposing_or_modifying_original_input() {
        let mut c = client();
        let input = json!({"file_path":"/project/src/main.rs","content":"fixture_secret"});
        let frame = request("a", "Write", input.clone());
        let actions = c.receive(frame.clone()).unwrap();
        assert!(
            matches!(actions.as_slice(), [Emit(Event::Approval{summary,..})]
            if summary.contains("src/main.rs") && !summary.contains("fixture_secret"))
        );
        assert!(matches!(
            c.decide("unknown", true),
            Err(Failure::InvalidInput)
        ));
        let actions = c.decide("a", true).unwrap();
        assert!(
            matches!(actions.as_slice(), [Send(v), Emit(Event::ApprovalClosed{..})]
            if v["response"]["request_id"] == "a"
            && v["response"]["response"] == json!({"behavior":"allow","updatedInput":input}))
        );
        assert!(matches!(c.decide("a", true), Err(Failure::InvalidInput)));
        assert!(matches!(c.receive(frame), Err(Failure::Protocol)));
    }

    #[test]
    fn deny_cancel_and_unsupported_requests_fail_closed() {
        let mut c = client();
        for id in ["a", "b"] {
            c.receive(request(id, "Bash", json!({"command":"git status"})))
                .unwrap();
        }
        let revoke = json!({"type":"control_cancel_request","request_id":"b"});
        assert!(
            matches!(c.receive(revoke).unwrap().as_slice(), [Emit(Event::ApprovalClosed{id})] if id=="b")
        );
        assert!(matches!(c.decide("b", true), Err(Failure::InvalidInput)));
        assert!(
            matches!(c.decide("a", false).unwrap().as_slice(), [Send(v),..] if v["response"]["response"]["behavior"] == "deny")
        );
        for frame in [
            request(
                "c",
                "Bash",
                json!({"command":"ls", "dangerouslyDisableSandbox":true}),
            ),
            request(
                "d",
                "Bash",
                json!({"command":"ls; echo fixture_secret","description":"safe"}),
            ),
            request("e", "Read", json!({"file_path":"../credentials"})),
            request("f", "AskUserQuestion", json!({})),
        ] {
            let denied = c.receive(frame).unwrap();
            assert!(
                matches!(denied.as_slice(), [Send(v), Emit(Event::Status{..})] if v["response"]["response"]["behavior"] == "deny")
            );
        }
        assert!(
            matches!(c.cancel().as_slice(), [Send(v)] if v["request"]["subtype"] == "interrupt")
        );
    }

    #[test]
    fn deduplicates_content_and_keeps_token_and_cost_scopes_separate() {
        let mut c = client();
        let session =
            json!({"type":"system","subtype":"init","session_id":SESSION,"apiKeySource":"hidden"});
        assert!(matches!(
            c.receive(session).unwrap().as_slice(),
            [
                Emit(Event::Session { resumed: true, .. }),
                Emit(Event::Status { .. })
            ]
        ));
        let child = json!({"type":"stream_event","parent_tool_use_id":"t","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"internal"}}});
        assert!(c.receive(child).unwrap().is_empty());
        let delta = json!({"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"hello"}}});
        assert!(
            matches!(c.receive(delta).unwrap().as_slice(), [Emit(Event::Message{text})] if text=="hello")
        );
        let message = json!({"type":"assistant","message":{"content":[{"type":"text","text":"hello"},{"type":"tool_use","id":"t","name":"Read","input":{"file_path":"hidden"}}]}});
        assert!(
            matches!(c.receive(message).unwrap().as_slice(), [Emit(Event::Tool{phase,..})] if *phase==ToolPhase::Started)
        );
        let reply = json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t","content":"hidden"}]}});
        assert!(
            matches!(c.receive(reply).unwrap().as_slice(), [Emit(Event::Tool{phase,..})] if *phase==ToolPhase::Completed)
        );
        let result = json!({"type":"result","subtype":"success","is_error":false,"result":"hello",
            "usage":{"input_tokens":3,"cache_read_input_tokens":7},"total_cost_usd":0.2});
        assert!(matches!(c.receive(result).unwrap().as_slice(), [
            Emit(Event::Usage{scope:turn,input:Some(3),cached:Some(7),output:None,cost_usd:None,..}),
            Emit(Event::Usage{scope:session,input:None,cost_usd:Some(_),..}),
            Action::CloseInput, Action::Finish,
        ] if *turn==UsageScope::Turn && *session==UsageScope::Session));
    }

    #[test]
    fn prevents_replay_and_reports_native_retries() {
        assert!(valid_session(SESSION));
        assert!(!valid_session("my-session"));
        assert!(!valid_session("/home/user/transcript.jsonl"));
        let mut c = client();
        let retry = json!({"type":"system","subtype":"api_retry","attempt":2,"error":"hidden"});
        assert!(matches!(
            c.receive(retry).unwrap().as_slice(),
            [Emit(Event::Reconnect { attempt: 2 })]
        ));
        let init =
            json!({"type":"control_response","response":{"subtype":"success","request_id":"init"}});
        assert!(matches!(c.receive(init), Err(Failure::Protocol)));
        c.receive(request("ready", "Read", json!({"file_path":"src/lib.rs"})))
            .unwrap();
        assert!(
            matches!(c.cancel().as_slice(), [Send(_),Emit(Event::ApprovalClosed{id})] if id=="ready")
        );
        assert!(matches!(
            c.decide("ready", true),
            Err(Failure::InvalidInput)
        ));
        assert!(matches!(
            c.receive(json!({"type":"result","subtype":"success","is_error":false})),
            Err(Failure::Protocol)
        ));
    }

    #[test]
    fn rejects_foreign_stream_before_init_on_resume() {
        let mut c = client();
        assert!(matches!(c.receive(json!({"type":"stream_event","session_id":"foreign","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"wrong"}}})),Err(Failure::Protocol)));
    }

    #[test]
    fn rejects_wrong_session_and_hides_error_text() {
        let mut c = client();
        let wrong = json!({"type":"system","subtype":"init","session_id":"wrong"});
        assert!(matches!(c.receive(wrong), Err(Failure::Protocol)));
        let error = json!({"type":"assistant","error":"authentication_failed","message":{"content":[{"type":"text","text":"hidden"}]}});
        assert!(c.receive(error).unwrap().is_empty());
        let failed = json!({"type":"result","subtype":"success","is_error":true,"result":"hidden","usage":{"input_tokens":2}});
        assert!(matches!(
            c.receive(failed).unwrap().as_slice(),
            [
                Emit(Event::Usage { .. }),
                Action::CloseInput,
                Action::Fail(Failure::Authentication)
            ]
        ));
    }
}
