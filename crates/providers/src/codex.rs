//! Public Codex app-server v2 protocol over private JSONL stdio.
//! https://developers.openai.com/codex/app-server/
use std::collections::{HashMap, HashSet};

use serde_json::{Value, json};

use crate::protocol::{Action, Event, Failure, Protocol, Turn, safe_command, safe_id, safe_path};
use crate::{Progress, Status, ToolPhase, UsageScope};

use Action::{Emit, Send};

const MAX_TRACKED: usize = 1024;

#[derive(PartialEq)]
enum Phase {
    Ready,
    Initializing,
    Opening,
    Starting,
    Running,
    Done,
}

pub(crate) struct Codex {
    request: Turn,
    phase: Phase,
    thread: String,
    turn: String,
    retries: u32,
    // Native RPC ids may be strings or integers. Keep the exact representation for replies.
    pending: HashMap<String, Value>,
    seen_requests: HashSet<String>,
    patches: HashMap<String, String>,
    streamed: HashSet<String>,
}

impl Codex {
    pub(crate) fn new(request: Turn) -> Self {
        Self {
            request,
            phase: Phase::Ready,
            thread: String::new(),
            turn: String::new(),
            retries: 0,
            pending: HashMap::new(),
            seen_requests: HashSet::new(),
            patches: HashMap::new(),
            streamed: HashSet::new(),
        }
    }

    fn response(&mut self, frame: &Value) -> Result<Vec<Action>, Failure> {
        if let Some(error) = frame.get("error") {
            return Err(match error["code"].as_i64() {
                Some(-32001) => Failure::Busy,
                Some(-32601) => Failure::Unsupported,
                _ => provider_error(&error["data"]),
            });
        }
        let result = frame
            .get("result")
            .filter(|v| v.is_object())
            .ok_or(Failure::Protocol)?;
        match (&self.phase, frame["id"].as_u64()) {
            (Phase::Initializing, Some(1)) => {
                let cwd = self.request.cwd.to_str().ok_or(Failure::InvalidInput)?;
                let mut params = json!({"cwd":cwd});
                if let Some(model) = &self.request.model {
                    params["model"] = json!(model);
                }
                let method = if let Some(id) = &self.request.resume {
                    params["threadId"] = json!(id);
                    params["excludeTurns"] = json!(true);
                    "thread/resume"
                } else {
                    "thread/start"
                };
                self.phase = Phase::Opening;
                // Inherit sandbox, approval policy and authentication from the installed CLI.
                Ok(vec![
                    Send(json!({"method":"initialized","params":{}})),
                    Send(json!({"id":2,"method":method,"params":params})),
                ])
            }
            (Phase::Opening, Some(2)) => {
                let id = identifier(&result["thread"]["id"])?;
                if self
                    .request
                    .resume
                    .as_deref()
                    .is_some_and(|saved| saved != id)
                {
                    return Err(Failure::Protocol);
                }
                let model = result["model"].as_str();
                if result
                    .get("model")
                    .is_some_and(|v| !v.is_null() && model.is_none())
                {
                    return Err(Failure::Protocol);
                }
                if let (Some(expected), Some(actual)) = (self.request.model.as_deref(), model)
                    && actual != expected
                {
                    return Err(Failure::Unsupported);
                }
                self.thread = id.into();
                self.phase = Phase::Starting;
                let mut actions = vec![Emit(Event::Session {
                    id: id.into(),
                    resumed: self.request.resume.is_some(),
                })];
                if let Some(current) = model.filter(|id| crate::catalog::safe_model(id)) {
                    actions.push(Emit(Event::SessionOptions {
                        resume: result["thread"]["ephemeral"] != true,
                        current_model: Some(current.into()),
                        model_choices: vec![],
                    }));
                }
                // Some clients omit the effective model on thread/resume.
                // Keep the explicit selection on the actual turn as well.
                let mut params =
                    json!({"threadId":id,"input":[{"type":"text","text":self.request.prompt}]});
                if let Some(model) = &self.request.model {
                    params["model"] = json!(model);
                }
                actions.push(Send(json!({"id":3,"method":"turn/start","params":params})));
                Ok(actions)
            }
            (Phase::Starting, Some(3)) => {
                let id = identifier(&result["turn"]["id"])?;
                if !self.turn.is_empty() && self.turn != id {
                    return Err(Failure::Protocol);
                }
                self.turn = id.into();
                self.phase = Phase::Running;
                Ok(vec![Emit(Event::Status {
                    state: Status::Running,
                })])
            }
            _ => Err(Failure::Protocol),
        }
    }

    fn notification(&mut self, method: &str, p: &Value) -> Result<Vec<Action>, Failure> {
        if self.thread.is_empty() || p["threadId"] != self.thread {
            return Ok(vec![]);
        }
        if method == "serverRequest/resolved" {
            let id = rpc_id(&p["requestId"])?;
            if self.pending.get(&id) == Some(&p["requestId"]) {
                self.pending.remove(&id);
                return Ok(vec![Emit(Event::ApprovalClosed { id })]);
            }
            return Ok(vec![]);
        }
        // A fast server can notify turn/started before replying to turn/start.
        if method == "turn/started" && self.phase == Phase::Starting && self.turn.is_empty() {
            self.turn = identifier(&p["turn"]["id"])?.into();
            return Ok(vec![]);
        }
        let turn = if method == "turn/completed" {
            &p["turn"]["id"]
        } else {
            &p["turnId"]
        };
        if self.turn.is_empty() || turn != &self.turn {
            return Ok(vec![]);
        }
        let action = match method {
            "item/agentMessage/delta" => {
                let text = p["delta"].as_str().ok_or(Failure::Protocol)?;
                if text.is_empty() {
                    return Ok(vec![]);
                }
                self.streamed.insert(identifier(&p["itemId"])?.into());
                if self.streamed.len() > MAX_TRACKED {
                    return Err(Failure::Protocol);
                }
                Emit(Event::Message { text: text.into() })
            }
            "item/started" | "item/completed" => {
                return self.item(&p["item"], method == "item/started");
            }
            "thread/tokenUsage/updated" => return Ok(usage(&p["tokenUsage"])),
            "turn/plan/updated" => progress(Progress::Plan),
            "turn/diff/updated" => progress(Progress::Diff),
            "item/mcpToolCall/progress" => progress(Progress::Mcp),
            "error" if p["willRetry"] == true => {
                self.retries = self.retries.saturating_add(1);
                Emit(Event::Reconnect {
                    attempt: self.retries,
                })
            }
            "error" => return Err(provider_error(&p["error"])),
            "turn/completed" => {
                self.phase = Phase::Done;
                let mut actions: Vec<_> = self
                    .pending
                    .drain()
                    .map(|(id, _)| Emit(Event::ApprovalClosed { id }))
                    .collect();
                actions.push(match p["turn"]["status"].as_str() {
                    Some("completed") => Action::Finish,
                    Some("interrupted") => Action::Fail(Failure::Cancelled),
                    Some("failed") => Action::Fail(provider_error(&p["turn"]["error"])),
                    _ => return Err(Failure::Protocol),
                });
                return Ok(actions);
            }
            // Includes raw reasoning, command output, account metadata and future events.
            _ => return Ok(vec![]),
        };
        Ok(vec![action])
    }

    fn item(&mut self, item: &Value, started: bool) -> Result<Vec<Action>, Failure> {
        let kind = item["type"].as_str().ok_or(Failure::Protocol)?;
        let id = identifier(&item["id"])?;
        match kind {
            "agentMessage" if !started && !self.streamed.remove(id) => {
                // Some servers only send the complete item. Never duplicate streamed text.
                let text = item["text"].as_str().ok_or(Failure::Protocol)?;
                return Ok(vec![Emit(Event::Message { text: text.into() })]);
            }
            "fileChange" => {
                self.patches.remove(id);
                if started && let Some(summary) = self.patch_summary(&item["changes"]) {
                    if self.patches.len() >= MAX_TRACKED {
                        return Err(Failure::Protocol);
                    }
                    self.patches.insert(id.into(), summary);
                }
            }
            "commandExecution"
            | "mcpToolCall"
            | "dynamicToolCall"
            | "collabToolCall"
            | "collabAgentToolCall"
            | "webSearch"
            | "imageView"
            | "imageGeneration" => {}
            _ => return Ok(vec![]),
        }
        let phase = if started {
            ToolPhase::Started
        } else {
            match item["status"].as_str() {
                Some("failed") => ToolPhase::Failed,
                Some("declined") => ToolPhase::Declined,
                Some("interrupted") => ToolPhase::Cancelled,
                _ => ToolPhase::Completed,
            }
        };
        Ok(vec![Emit(Event::Tool {
            id: id.into(),
            name: kind.into(),
            phase,
        })])
    }

    // File approval requests only carry an itemId. The targets are in item/started.
    fn patch_summary(&self, changes: &Value) -> Option<String> {
        let changes = changes.as_array()?;
        if changes.is_empty() || changes.len() > 8 {
            return None;
        }
        let mut paths = vec![];
        for change in changes {
            let kind = &change["kind"];
            let op = kind["type"].as_str()?;
            if !matches!(op, "add" | "update" | "delete")
                || !kind["move_path"].is_null()
                || !kind["movePath"].is_null()
                || !kind["movePathUri"].is_null()
            {
                return None;
            }
            let path = safe_path(&self.request.cwd, change["path"].as_str()?)?;
            paths.push(format!("{op} {path}"));
        }
        Some(paths.join(", "))
    }

    fn approval(&self, method: &str, p: &Value) -> Option<(&'static str, String)> {
        if self.turn.is_empty() || p["threadId"] != self.thread || p["turnId"] != self.turn {
            return None;
        }
        let item = p["itemId"].as_str().filter(|id| safe_id(id))?;
        match method {
            "item/commandExecution/requestApproval" => {
                let command = p["command"].as_str()?;
                let choices = &p["availableDecisions"];
                if !reviewable_command(command)
                    || (!p["kind"].is_null() && p["kind"] != "command")
                    || !p["networkApprovalContext"].is_null()
                    || !p["additionalPermissions"].is_null()
                    || (!p["cwd"].is_null() && p["cwd"].as_str() != self.request.cwd.to_str())
                    || (!choices.is_null() && !choices.as_array()?.iter().any(|d| d == "accept"))
                {
                    return None;
                }
                Some(("commandExecution", command.into()))
            }
            "item/fileChange/requestApproval" if p["grantRoot"].is_null() => {
                Some(("fileChange", self.patches.get(item)?.clone()))
            }
            _ => None,
        }
    }

    fn server_request(
        &mut self,
        method: &str,
        native_id: &Value,
        p: &Value,
    ) -> Result<Vec<Action>, Failure> {
        let id = rpc_id(native_id)?;
        if self.seen_requests.len() >= MAX_TRACKED || !self.seen_requests.insert(id.clone()) {
            return Err(Failure::Protocol);
        }
        if let Some((tool, summary)) = self.approval(method, p) {
            self.pending.insert(id.clone(), native_id.clone());
            return Ok(vec![Emit(Event::Approval {
                id,
                tool: tool.into(),
                summary,
            })]);
        }
        // No UI for broader grants, secret-bearing forms or policy amendments.
        // Reply negatively instead of silently dropping a request and hanging the CLI.
        let result = match method {
            "item/commandExecution/requestApproval" | "item/fileChange/requestApproval" => {
                json!({"decision":"decline"})
            }
            "item/permissions/requestApproval" => json!({"permissions":{},"scope":"turn"}),
            "mcpServer/elicitation/request" => json!({"action":"decline","content":null}),
            _ => {
                return Ok(vec![
                    Send(
                        json!({"id":native_id,"error":{"code":-32601,"message":"Unsupported client request"}}),
                    ),
                    progress(Progress::UnsupportedRequest),
                ]);
            }
        };
        Ok(vec![
            Send(json!({"id":native_id,"result":result})),
            progress(Progress::PermissionDeclined),
        ])
    }
}

impl Protocol for Codex {
    fn args(&self) -> Vec<String> {
        vec!["app-server".into(), "--listen".into(), "stdio://".into()]
    }

    fn start(&mut self) -> Result<Vec<Action>, Failure> {
        if self.phase != Phase::Ready {
            return Err(Failure::Protocol);
        }
        self.phase = Phase::Initializing;
        Ok(vec![Send(
            json!({"id":1,"method":"initialize","params":{"clientInfo":{
                "name":"accordcode", "title":"AccordCode", "version":env!("CARGO_PKG_VERSION")
            }}}),
        )])
    }

    fn receive(&mut self, frame: Value) -> Result<Vec<Action>, Failure> {
        if matches!(self.phase, Phase::Ready | Phase::Done) {
            return Err(Failure::Protocol);
        }
        match (frame.get("method"), frame.get("id")) {
            (Some(Value::String(method)), Some(id)) => {
                self.server_request(method, id, &frame["params"])
            }
            (Some(Value::String(method)), None) => self.notification(method, &frame["params"]),
            (None, Some(_)) => self.response(&frame),
            _ => Err(Failure::Protocol),
        }
    }

    fn decide(&mut self, id: &str, allow: bool) -> Result<Vec<Action>, Failure> {
        let native_id = self.pending.remove(id).ok_or(Failure::InvalidInput)?;
        let decision = if allow { "accept" } else { "decline" };
        Ok(vec![
            Send(json!({"id":native_id,"result":{"decision":decision}})),
            Emit(Event::ApprovalClosed { id: id.into() }),
        ])
    }

    fn cancel(&mut self) -> Vec<Action> {
        if self.phase == Phase::Done {
            return vec![];
        }
        self.phase = Phase::Done;
        self.pending.clear();
        if self.turn.is_empty() {
            return vec![];
        }
        vec![Send(json!({"id":4,"method":"turn/interrupt","params":{
            "threadId":self.thread, "turnId":self.turn
        }}))]
    }
}

// Codex may render its shell invocation instead of the inner command. Permit
// only exact wrappers and keep the entire invocation visible for review.
fn reviewable_command(command: &str) -> bool {
    if safe_command(command) {
        return true;
    }
    let Some((shell, body)) = command.split_once(" -lc ") else {
        return false;
    };
    if !matches!(
        shell,
        "/bin/bash" | "/bin/sh" | "/bin/zsh" | "/usr/bin/bash" | "/usr/bin/zsh"
    ) {
        return false;
    }
    let body = body
        .strip_prefix('\'')
        .and_then(|s| s.strip_suffix('\''))
        .unwrap_or(body);
    safe_command(body) && (command.ends_with('\'') || !body.contains(' '))
}

fn identifier(value: &Value) -> Result<&str, Failure> {
    value
        .as_str()
        .filter(|v| safe_id(v))
        .ok_or(Failure::Protocol)
}

fn rpc_id(value: &Value) -> Result<String, Failure> {
    if let Some(n) = value.as_i64() {
        return Ok(n.to_string());
    }
    identifier(value).map(str::to_owned)
}

fn progress(stage: Progress) -> Action {
    Emit(Event::Progress { stage })
}

fn provider_error(error: &Value) -> Failure {
    match error["codexErrorInfo"].as_str() {
        Some("unauthorized") => Failure::Authentication,
        Some("serverOverloaded" | "rateLimitExceeded") => Failure::Busy,
        Some("sandboxError" | "inferenceHookDenied") => Failure::PermissionDenied,
        _ => Failure::Provider,
    }
}

fn usage(value: &Value) -> Vec<Action> {
    let mut actions = vec![];
    let total = &value["total"];
    if total.is_object() {
        actions.push(Emit(Event::Usage {
            scope: UsageScope::Thread,
            total: total["totalTokens"].as_u64(),
            input: total["inputTokens"].as_u64(),
            output: total["outputTokens"].as_u64(),
            cached: total["cachedInputTokens"].as_u64(),
            cache_write: total["cacheWriteInputTokens"].as_u64(),
            reasoning: total["reasoningOutputTokens"].as_u64(),
            cost_usd: None,
        }));
    }
    if let (Some(used), Some(limit)) = (
        value["last"]["totalTokens"].as_u64(),
        value["modelContextWindow"].as_u64(),
    ) {
        actions.push(Emit(Event::Context { used, limit }));
    }
    actions
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opening() -> Codex {
        let mut c = Codex::new(Turn {
            cwd: "/project".into(),
            prompt: "prompt on stdin".into(),
            model: Some("m".into()),
            resume: Some("th".into()),
        });
        assert_eq!(c.args(), ["app-server", "--listen", "stdio://"]);
        assert!(
            matches!(c.start().unwrap().as_slice(), [Send(v)] if v["params"]["clientInfo"]["name"] == "accordcode")
        );
        let actions = c.receive(json!({"id":1,"result":{}})).unwrap();
        assert!(
            matches!(actions.as_slice(), [Send(init), Send(request)] if init["method"] == "initialized"
            && request == &json!({"id":2,"method":"thread/resume","params":{
                "threadId":"th","model":"m","cwd":"/project","excludeTurns":true
            }}))
        );
        c
    }

    #[test]
    fn model_mismatch_stops_before_turn_start() {
        let response = json!({"id":2,"result":{"thread":{"id":"th"},"model":"other"}});
        assert!(matches!(
            opening().receive(response),
            Err(Failure::Unsupported)
        ));
    }

    fn running() -> Codex {
        let mut c = opening();
        let actions = c
            .receive(json!({"id":2,"result":{"thread":{"id":"th","preview":"private"}}}))
            .unwrap();
        assert!(
            matches!(actions.as_slice(), [Emit(Event::Session{id,resumed:true}),Send(v)]
            if id=="th" && v["params"]["model"]=="m" && v["method"]=="turn/start" && v["params"]["input"][0]["text"]=="prompt on stdin")
        );
        c.receive(json!({"method":"turn/started","params":{"threadId":"th","turn":{"id":"t"}}}))
            .unwrap();
        c.receive(json!({"id":3,"result":{"turn":{"id":"t"}}}))
            .unwrap();
        c
    }

    fn request() -> Value {
        json!({"method":"item/commandExecution/requestApproval","id":9,
            "params":{"threadId":"th","turnId":"t","itemId":"call","command":"cargo test","reason":"private"}})
    }

    #[test]
    fn scopes_stream_and_never_replays_deltas_or_command_output() {
        let mut c = running();
        let mut delta = json!({"method":"item/agentMessage/delta","params":{
            "threadId":"th","turnId":"old","itemId":"m","delta":"hello"
        }});
        assert!(c.receive(delta.clone()).unwrap().is_empty());
        delta["params"]["turnId"] = json!("t");
        assert!(
            matches!(c.receive(delta).unwrap().as_slice(),[Emit(Event::Message{text})] if text=="hello")
        );
        let mut done = json!({"method":"item/completed","params":{"threadId":"th","turnId":"t",
            "item":{"type":"agentMessage","id":"m","text":"hello"}}});
        assert!(c.receive(done.clone()).unwrap().is_empty());
        done["params"]["item"] = json!({"type":"commandExecution","id":"call","status":"failed","aggregatedOutput":"sk-secret"});
        assert!(
            matches!(c.receive(done).unwrap().as_slice(),[Emit(Event::Tool{id,name,phase})]
            if id=="call" && name=="commandExecution" && *phase==ToolPhase::Failed)
        );
        let end = json!({"method":"turn/completed","params":{"threadId":"th","turn":{"id":"t","status":"completed"}}});
        assert!(matches!(
            c.receive(end.clone()).unwrap().as_slice(),
            [Action::Finish]
        ));
        assert!(matches!(c.receive(end), Err(Failure::Protocol)));
    }

    #[test]
    fn preserves_id_type_and_forgets_resolved_prompts() {
        let mut c = running();
        assert!(
            matches!(c.receive(request()).unwrap().as_slice(),[Emit(Event::Approval{id,summary,..})] if id=="9" && summary=="cargo test")
        );
        let actions = c.decide("9", true).unwrap();
        assert!(
            matches!(actions.as_slice(), [Send(v),Emit(Event::ApprovalClosed{..})] if *v==json!({"id":9,"result":{"decision":"accept"}}))
        );
        assert!(c.decide("9", true).is_err());
        assert!(matches!(c.receive(request()), Err(Failure::Protocol)));
        let mut second = request();
        second["id"] = json!("new");
        c.receive(second).unwrap();
        let resolved =
            json!({"method":"serverRequest/resolved","params":{"threadId":"th","requestId":"new"}});
        assert!(
            matches!(c.receive(resolved).unwrap().as_slice(),[Emit(Event::ApprovalClosed{id})] if id=="new")
        );
        assert!(c.decide("new", true).is_err());
    }

    #[test]
    fn refuses_opaque_grants_or_cross_turn_prompts() {
        assert!(reviewable_command("/bin/bash -lc 'cargo test'"));
        assert!(!reviewable_command("/bin/bash -lc 'cargo test' && ls"));
        for (key, value) in [
            ("threadId", json!("wrong")),
            ("turnId", json!("old")),
            ("kind", json!("writeStdin")),
            ("networkApprovalContext", json!({"host":"example.org"})),
            ("command", json!("cargo test && echo sk-secret")),
            ("additionalPermissions", json!({"network":{"enabled":true}})),
            ("availableDecisions", json!(["acceptForSession", "decline"])),
        ] {
            let mut c = running();
            let mut r = request();
            r["params"][key] = value;
            assert!(
                matches!(c.receive(r).unwrap().as_slice(),[Send(v),Emit(Event::Progress{..})] if v["result"]["decision"]=="decline")
            );
            assert!(c.decide("9", true).is_err());
        }
        let mut c = running();
        let r = json!({"id":1,"method":"account/chatgptAuthTokens/refresh","params":{}});
        assert!(
            matches!(c.receive(r).unwrap().as_slice(), [Send(v),_] if v["error"]["code"]==-32601)
        );
    }

    #[test]
    fn patch_prompt_uses_all_targets_and_no_diff() {
        let mut c = running();
        let item = json!({"method":"item/started","params":{"threadId":"th","turnId":"t",
        "item":{"type":"fileChange","id":"call","changes":[
            {"kind":{"type":"add"},"path":"a.rs","diff":"sk-secret"},
            {"kind":{"type":"update"},"path":"src/main.rs","diff":"private"}
        ]}}});
        c.receive(item).unwrap();
        let mut r = request();
        r["id"] = json!("file");
        r["method"] = json!("item/fileChange/requestApproval");
        assert!(
            matches!(c.receive(r).unwrap().as_slice(),[Emit(Event::Approval{summary,..})] if summary=="add a.rs, update src/main.rs")
        );
        assert!(
            matches!(c.decide("file",false).unwrap().as_slice(),[Send(v),_] if *v==json!({"id":"file","result":{"decision":"decline"}}))
        );
    }

    #[test]
    fn native_retry_and_usage_are_reports_only() {
        let mut c = running();
        let retry = json!({"method":"error","params":{"threadId":"th","turnId":"t","willRetry":true,
            "error":{"message":"private","codexErrorInfo":"serverOverloaded"}}});
        assert!(matches!(
            c.receive(retry).unwrap().as_slice(),
            [Emit(Event::Reconnect { attempt: 1 })]
        ));
        let usage = json!({"method":"thread/tokenUsage/updated","params":{"threadId":"th","turnId":"t",
            "tokenUsage":{"total":{"totalTokens":40,"inputTokens":30,"cachedInputTokens":9,"outputTokens":10,"reasoningOutputTokens":3},
                "last":{"totalTokens":12},"modelContextWindow":1024}}});
        assert!(matches!(c.receive(usage).unwrap().as_slice(),[
            Emit(Event::Usage{scope,total:Some(40),input:Some(30),output:Some(10),cached:Some(9),reasoning:Some(3),cost_usd:None,..}),
            Emit(Event::Context{used:12,limit:1024})
        ] if *scope==UsageScope::Thread));
        assert!(
            matches!(c.cancel().as_slice(),[Send(v)] if v["method"]=="turn/interrupt" && v["params"]==json!({"threadId":"th","turnId":"t"}))
        );
        assert!(c.cancel().is_empty());
    }

    #[test]
    fn mismatched_resume_fails_before_prompt_and_errors_are_sanitized() {
        let wrong = json!({"id":2,"result":{"thread":{"id":"other"}}});
        assert!(matches!(opening().receive(wrong), Err(Failure::Protocol)));
        let failed = json!({"method":"turn/completed","params":{"threadId":"th",
            "turn":{"id":"t","status":"failed","error":{"codexErrorInfo":"unauthorized","message":"sk-secret"}}}});
        assert!(matches!(
            running().receive(failed).unwrap().as_slice(),
            [Action::Fail(Failure::Authentication)]
        ));
    }
}
