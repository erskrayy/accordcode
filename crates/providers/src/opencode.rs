//! OpenCode ACP v1 over stdio. See https://opencode.ai/docs/cli/acp/.
//! One prompt per process. Only the installed agent owns its session and authentication.
use std::collections::{BTreeMap, HashSet};

use serde_json::{Value, json};

use crate::catalog::safe_model;
use crate::protocol::{Action, Event, Failure, Protocol, Turn, safe_command, safe_id, safe_path};
use crate::{Progress, Status, ToolPhase, UsageScope};

/// There is at most one outgoing request in flight. Incoming requests use a
/// separate ID space and can be concurrent (e.g. parallel subagent tools).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Idle,
    Initialize,
    Session,
    Model,
    Prompt,
    Done,
}

struct Permission {
    rpc_id: Value,
    allow: String,
    reject: String,
}

pub(crate) struct OpenCode {
    turn: Turn,
    phase: Phase,
    session: String,
    can_resume: bool,
    pending: BTreeMap<String, Permission>,
    seen: HashSet<String>,
}

impl OpenCode {
    pub(crate) fn new(turn: Turn) -> Self {
        Self {
            turn,
            phase: Phase::Idle,
            session: String::new(),
            can_resume: false,
            pending: BTreeMap::new(),
            seen: HashSet::new(),
        }
    }

    fn request(&mut self, phase: Phase, method: &str, params: Value) -> Action {
        self.phase = phase;
        Action::Send(json!({"jsonrpc":"2.0", "id":phase as u64, "method":method, "params":params}))
    }

    fn open(&mut self, init: &Value) -> Result<Vec<Action>, Failure> {
        if init["protocolVersion"] != 1 {
            return Err(Failure::Unsupported);
        }
        let caps = &init["agentCapabilities"];
        self.can_resume =
            caps["sessionCapabilities"]["resume"].is_object() || caps["loadSession"] == true;
        let cwd = self.turn.cwd.to_str().ok_or(Failure::InvalidInput)?;
        let mut params = json!({"cwd":cwd, "mcpServers":[]});
        let method = if let Some(id) = &self.turn.resume {
            params["sessionId"] = json!(id);
            if caps["sessionCapabilities"]["resume"].is_object() {
                "session/resume"
            } else if caps["loadSession"] == true {
                "session/load"
            } else {
                return Err(Failure::Unsupported);
            }
        } else {
            "session/new"
        };
        Ok(vec![self.request(Phase::Session, method, params)])
    }

    fn configure(&mut self, result: &Value) -> Result<Vec<Action>, Failure> {
        self.session = match &self.turn.resume {
            Some(id) if result.get("sessionId").is_none() || result["sessionId"] == *id => {
                id.clone()
            }
            Some(_) => return Err(Failure::Protocol),
            None => result["sessionId"]
                .as_str()
                .filter(|s| safe_id(s))
                .ok_or(Failure::Protocol)?
                .to_owned(),
        };
        let session = Action::Emit(Event::Session {
            id: self.session.clone(),
            resumed: self.turn.resume.is_some(),
        });
        if let Some(model) = &self.turn.model {
            let option = model_option(result)?;
            if option["currentValue"] != *model {
                // ACP allows both flat and grouped select options. Never fall
                // back to charging the configured default for an unknown model.
                let offered = |v: &Value| v["value"] == *model;
                if !option["options"].as_array().is_some_and(|options| {
                    options.iter().any(|v| {
                        offered(v)
                            || v["options"]
                                .as_array()
                                .is_some_and(|group| group.iter().any(offered))
                    })
                }) {
                    return Err(Failure::Unsupported);
                }
                let params = json!({"sessionId":self.session,"configId":"model","value":model});
                return Ok(vec![
                    session,
                    self.request(Phase::Model, "session/set_config_option", params),
                ]);
            }
        }
        Ok(vec![session, self.options(result), self.prompt()])
    }

    fn options(&self, result: &Value) -> Action {
        let mut model_choices = Vec::new();
        let mut current_model = None;
        if let Ok(option) = model_option(result) {
            current_model = option["currentValue"]
                .as_str()
                .filter(|id| safe_model(id))
                .map(String::from);
            for entry in option["options"].as_array().into_iter().flatten() {
                let values = entry["options"]
                    .as_array()
                    .map(Vec::as_slice)
                    .unwrap_or_else(|| std::slice::from_ref(entry));
                for item in values {
                    if let Some(id) = item["value"].as_str().filter(|id| safe_model(id))
                        && model_choices.len() < 512
                    {
                        model_choices.push(id.to_owned());
                    }
                }
            }
        }
        Action::Emit(Event::SessionOptions {
            resume: self.can_resume,
            current_model,
            model_choices,
        })
    }

    fn prompt(&mut self) -> Action {
        let params =
            json!({"sessionId":self.session,"prompt":[{"type":"text","text":self.turn.prompt}]});
        self.request(Phase::Prompt, "session/prompt", params)
    }

    fn permission(&mut self, rpc_id: &Value, params: &Value) -> Result<Vec<Action>, Failure> {
        let id = request_id(rpc_id).ok_or(Failure::Protocol)?;
        if self.seen.len() >= 4096 || !self.seen.insert(id.clone()) {
            return Err(Failure::Protocol);
        }
        let tool = &params["toolCall"];
        let kind = tool_kind(tool);
        let input = &tool["rawInput"];
        // Titles, diffs, descriptions and arbitrary raw inputs are not safe
        // frontend data. Permit a single inspectable operation only.
        let target = match kind {
            "execute"
                if input.as_object().is_some_and(|fields| {
                    fields.keys().all(|key| {
                        matches!(
                            key.as_str(),
                            "command" | "description" | "timeout" | "workdir"
                        )
                    }) && fields.get("workdir").is_none_or(|cwd| {
                        cwd.as_str()
                            .is_some_and(|s| std::path::Path::new(s) == self.turn.cwd)
                    })
                }) =>
            {
                input["command"]
                    .as_str()
                    .filter(|s| safe_command(s))
                    .map(str::to_owned)
            }
            "read" | "edit" | "delete" => input
                .get("filePath")
                .or_else(|| input.get("path"))
                .and_then(Value::as_str)
                .and_then(|path| safe_path(&self.turn.cwd, path)),
            _ => None,
        };
        let (Some((allow, reject)), Some(target), true) = (
            once_options(&params["options"]),
            target,
            self.phase == Phase::Prompt
                && self.pending.len() < 32
                && params["sessionId"] == self.session
                && tool["toolCallId"].as_str().is_some_and(safe_id),
        ) else {
            return Ok(vec![reply(rpc_id, None), status(Status::PermissionDenied)]);
        };
        self.pending.insert(
            id.clone(),
            Permission {
                rpc_id: rpc_id.clone(),
                allow,
                reject,
            },
        );
        Ok(vec![Action::Emit(Event::Approval {
            id,
            tool: kind.into(),
            summary: format!("{kind}: {target}"),
        })])
    }

    fn close_permissions(&mut self) -> Vec<Action> {
        std::mem::take(&mut self.pending)
            .into_iter()
            .flat_map(|(id, p)| {
                [
                    reply(&p.rpc_id, None),
                    Action::Emit(Event::ApprovalClosed { id }),
                ]
            })
            .collect()
    }

    fn update(&self, params: &Value) -> Result<Vec<Action>, Failure> {
        // session/load replays old messages before its response. Do not emit
        // history as new results or mix notifications from unrelated sessions.
        if self.phase != Phase::Prompt || params["sessionId"] != self.session {
            return Ok(vec![]);
        }
        let u = &params["update"];
        let meta = &u["_meta"];
        let event = match u["sessionUpdate"].as_str().ok_or(Failure::Protocol)? {
            "agent_message_chunk"
                if u["content"]["type"] == "text" && meta["opencode/child-session"].is_null() =>
            {
                Event::Message {
                    text: u["content"]["text"]
                        .as_str()
                        .ok_or(Failure::Protocol)?
                        .to_owned(),
                }
            }
            "tool_call" | "tool_call_update" => {
                let id = u["toolCallId"]
                    .as_str()
                    .filter(|s| safe_id(s))
                    .ok_or(Failure::Protocol)?;
                let phase = match u["status"].as_str() {
                    Some("in_progress") => ToolPhase::InProgress,
                    Some("completed") => ToolPhase::Completed,
                    Some("failed") => ToolPhase::Failed,
                    Some("pending") => ToolPhase::Pending,
                    _ if u["sessionUpdate"] == "tool_call" => ToolPhase::Pending,
                    _ => return Ok(vec![]),
                };
                Event::Tool {
                    id: id.into(),
                    name: tool_kind(u).into(),
                    phase,
                }
            }
            "plan" => Event::Progress {
                stage: Progress::Planning,
            },
            "agent_thought_chunk" => Event::Progress {
                stage: Progress::Thinking,
            },
            "session_info_update" if meta.get("opencode/retry").is_some() => {
                // This is a retry by the agent, never a local prompt replay.
                if let Some(attempt) = meta["opencode/retry"]["attempt"]
                    .as_u64()
                    .and_then(|n| u32::try_from(n).ok())
                {
                    return Ok(vec![Action::Emit(Event::Reconnect { attempt })]);
                }
                return Ok(vec![status(if meta["opencode/retry"].is_null() {
                    Status::Running
                } else {
                    Status::Retrying
                })]);
            }
            "session_info_update" if meta["opencode/compaction"].is_object() => Event::Progress {
                stage: match meta["opencode/compaction"]["status"].as_str() {
                    Some("completed") => Progress::Compacted,
                    Some("failed") => Progress::CompactionFailed,
                    _ => Progress::Compacting,
                },
            },
            "usage_update" if meta["opencode/child-session"].is_null() => {
                let mut out = vec![];
                if let (Some(used), Some(limit)) = (u["used"].as_u64(), u["size"].as_u64()) {
                    out.push(Action::Emit(Event::Context { used, limit }));
                }
                let cost = &u["cost"];
                let usd = if cost["currency"] == "USD" {
                    cost["amount"].as_f64().filter(|amount| *amount >= 0.)
                } else {
                    None
                };
                if usd.is_some() || u["cumulativeUsage"].is_object() {
                    out.push(usage(UsageScope::Session, &u["cumulativeUsage"], usd));
                }
                return Ok(out);
            }
            "token_usage" if u["usage"].is_object() => {
                return Ok(vec![usage(UsageScope::Call, &u["usage"], None)]);
            }
            _ => return Ok(vec![]),
        };
        Ok(vec![Action::Emit(event)])
    }

    fn complete(&mut self, result: &Value) -> Result<Vec<Action>, Failure> {
        self.phase = Phase::Done;
        let mut out = self.close_permissions();
        if result["usage"].is_object() {
            out.push(usage(UsageScope::Turn, &result["usage"], None));
        }
        match result["stopReason"].as_str() {
            Some("end_turn") => out.push(Action::Finish),
            Some("cancelled") => out.push(Action::Fail(Failure::Cancelled)),
            Some(reason @ ("max_tokens" | "max_turn_requests" | "refusal")) => {
                out.push(status(match reason {
                    "max_tokens" => Status::MaxTokens,
                    "max_turn_requests" => Status::MaxTurnRequests,
                    _ => Status::Refusal,
                }));
                out.push(Action::Finish);
            }
            _ => return Err(Failure::Protocol),
        }
        Ok(out)
    }
}

impl Protocol for OpenCode {
    fn args(&self) -> Vec<String> {
        vec!["acp".into()]
    }

    fn start(&mut self) -> Result<Vec<Action>, Failure> {
        if self.phase != Phase::Idle || !self.turn.cwd.is_absolute() {
            return Err(Failure::InvalidInput);
        }
        Ok(vec![self.request(
            Phase::Initialize,
            "initialize",
            json!({
                "protocolVersion":1,"clientCapabilities":{},
                "clientInfo":{"name":"accordcode","version":env!("CARGO_PKG_VERSION")}
            }),
        )])
    }

    fn receive(&mut self, frame: Value) -> Result<Vec<Action>, Failure> {
        if frame["jsonrpc"] != "2.0" || matches!(self.phase, Phase::Idle | Phase::Done) {
            return Err(Failure::Protocol);
        }
        if let Some(method) = frame.get("method") {
            let params = &frame["params"];
            return match (method.as_str(), frame.get("id")) {
                (Some("session/request_permission"), Some(id)) => self.permission(id, params),
                (Some("session/update"), None) => self.update(params),
                (Some("$/cancel_request"), None) => {
                    if let Some(id) = request_id(&params["requestId"])
                        && self
                            .pending
                            .get(&id)
                            .is_some_and(|p| p.rpc_id == params["requestId"])
                        && let Some(p) = self.pending.remove(&id)
                    {
                        return Ok(vec![
                            reply(&p.rpc_id, None),
                            Action::Emit(Event::ApprovalClosed { id }),
                        ]);
                    }
                    Ok(vec![])
                }
                (Some(_), Some(id)) => Ok(vec![Action::Send(json!({
                    "jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":"Method not supported"}
                }))]),
                (Some(_), None) => Ok(vec![]),
                _ => Err(Failure::Protocol),
            };
        }
        if frame["id"] != self.phase as u64 {
            return Err(Failure::Protocol);
        }
        if let Some(error) = frame.get("error") {
            return Err(match error["code"].as_i64() {
                Some(-32000) => Failure::Authentication,
                Some(-32800) => Failure::Cancelled,
                Some(-32601) => Failure::Unsupported,
                _ => Failure::Provider,
            });
        }
        let result = frame
            .get("result")
            .filter(|r| r.is_object())
            .ok_or(Failure::Protocol)?;
        if matches!(self.phase, Phase::Model | Phase::Prompt)
            && result
                .get("sessionId")
                .is_some_and(|id| id != &self.session)
        {
            return Err(Failure::Protocol);
        }
        match self.phase {
            Phase::Initialize => self.open(result),
            Phase::Session => self.configure(result),
            Phase::Model
                if model_option(result)?["currentValue"].as_str() == self.turn.model.as_deref() =>
            {
                Ok(vec![self.options(result), self.prompt()])
            }
            Phase::Model => Err(Failure::Unsupported),
            Phase::Prompt => self.complete(result),
            _ => Err(Failure::Protocol),
        }
    }

    fn decide(&mut self, id: &str, allow: bool) -> Result<Vec<Action>, Failure> {
        let p = self.pending.remove(id).ok_or(Failure::InvalidInput)?;
        let option = if allow { &p.allow } else { &p.reject };
        Ok(vec![
            reply(&p.rpc_id, Some(option)),
            Action::Emit(Event::ApprovalClosed { id: id.into() }),
        ])
    }

    fn cancel(&mut self) -> Vec<Action> {
        let mut out = vec![];
        if self.phase == Phase::Prompt {
            out.push(Action::Send(json!({"jsonrpc":"2.0","method":"session/cancel","params":{"sessionId":self.session}})));
        }
        self.phase = Phase::Done;
        out.extend(self.close_permissions());
        out
    }
}

fn model_option(result: &Value) -> Result<&Value, Failure> {
    result["configOptions"]
        .as_array()
        .and_then(|options| {
            let mut matching = options.iter().filter(|o| o["id"] == "model");
            let option = matching.next()?;
            (matching.next().is_none() && option["type"] == "select").then_some(option)
        })
        .ok_or(Failure::Unsupported)
}

fn tool_kind(tool: &Value) -> &'static str {
    match tool["kind"].as_str() {
        Some("read") => "read",
        Some("edit") => "edit",
        Some("delete") => "delete",
        Some("move") => "move",
        Some("search") => "search",
        Some("execute") => "execute",
        Some("fetch") => "fetch",
        Some("think") => "think",
        Some("switch_mode") => "switch_mode",
        _ => "other",
    }
}

fn request_id(id: &Value) -> Option<String> {
    id.as_str()
        .filter(|s| safe_id(s))
        .map(str::to_owned)
        .or_else(|| id.as_u64().map(|n| n.to_string()))
}

fn once_options(value: &Value) -> Option<(String, String)> {
    let mut allow = None;
    let mut reject = None;
    let mut ids = HashSet::new();
    for option in value.as_array()? {
        let id = option["optionId"].as_str()?;
        if !safe_id(id) || !ids.insert(id) {
            return None;
        }
        match option["kind"].as_str()? {
            "allow_once" => allow = Some(id.to_owned()),
            "reject_once" => reject = Some(id.to_owned()),
            _ => {}
        }
    }
    Some((allow?, reject?))
}

fn reply(id: &Value, selected: Option<&str>) -> Action {
    let outcome = match selected {
        Some(option) => json!({"outcome":"selected","optionId":option}),
        None => json!({"outcome":"cancelled"}),
    };
    Action::Send(json!({"jsonrpc":"2.0","id":id,"result":{"outcome":outcome}}))
}

fn status(state: Status) -> Action {
    Action::Emit(Event::Status { state })
}

fn usage(scope: UsageScope, u: &Value, cost_usd: Option<f64>) -> Action {
    Action::Emit(Event::Usage {
        scope,
        total: u["totalTokens"].as_u64(),
        input: u["inputTokens"].as_u64(),
        output: u["outputTokens"].as_u64(),
        cached: u["cachedReadTokens"].as_u64(),
        cache_write: u["cachedWriteTokens"].as_u64(),
        reasoning: u["thoughtTokens"].as_u64(),
        cost_usd,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn begin(resume: Option<&str>, model: Option<&str>) -> OpenCode {
        let mut client = OpenCode::new(Turn {
            cwd: "/project".into(),
            prompt: "first\nsecond".into(),
            resume: resume.map(str::to_owned),
            model: model.map(str::to_owned),
        });
        assert_eq!(client.args(), ["acp"]);
        let init = client.start().unwrap();
        assert_eq!(sent(&init)["method"], "initialize");
        assert_eq!(sent(&init)["params"]["clientCapabilities"], json!({}));
        client
    }

    fn result(id: u64, result: Value) -> Value {
        json!({"jsonrpc":"2.0","id":id,"result":result})
    }

    fn sent(actions: &[Action]) -> &Value {
        actions
            .iter()
            .find_map(|action| match action {
                Action::Send(value) => Some(value),
                _ => None,
            })
            .unwrap()
    }

    fn init(caps: Value) -> Value {
        result(1, json!({"protocolVersion":1,"agentCapabilities":caps}))
    }

    fn update(update: Value) -> Value {
        json!({"jsonrpc":"2.0","method":"session/update",
            "params":{"sessionId":"ses_1","update":update}})
    }

    fn running() -> OpenCode {
        let mut client = begin(None, None);
        let start = client.receive(init(json!({}))).unwrap();
        assert_eq!(sent(&start)["method"], "session/new");
        assert_eq!(
            sent(&start)["params"],
            json!({"cwd":"/project","mcpServers":[]})
        );
        let actions = client
            .receive(result(2, json!({"sessionId":"ses_1"})))
            .unwrap();
        assert_eq!(
            sent(&actions)["params"]["prompt"],
            json!([{"type":"text","text":"first\nsecond"}])
        );
        client
    }

    fn permission(id: Value) -> Value {
        json!({"jsonrpc":"2.0","method":"session/request_permission","id":id,"params":{
            "sessionId":"ses_1",
            "toolCall":{"toolCallId":"call1","kind":"execute","rawInput":{"command":"git status"},
                "title":"Bearer fake-secret"},
            "options":[{"kind":"allow_always","optionId":"persistent"},
                {"kind":"allow_once","optionId":"one"},{"kind":"reject_once","optionId":"no"}]
        }})
    }

    #[test]
    fn resume_requires_support_and_filters_loaded_history() {
        let mut unsupported = begin(Some("ses_1"), None);
        assert!(matches!(
            unsupported.receive(init(json!({}))),
            Err(Failure::Unsupported)
        ));
        for (caps, method) in [
            (json!({"loadSession":true}), "session/load"),
            (
                json!({"loadSession":true,"sessionCapabilities":{"resume":{}}}),
                "session/resume",
            ),
        ] {
            let mut client = begin(Some("ses_1"), None);
            let open = client.receive(init(caps)).unwrap();
            assert_eq!(sent(&open)["method"], method);
            assert_eq!(sent(&open)["params"]["sessionId"], "ses_1");
            let message = update(
                json!({"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"answer"}}),
            );
            assert!(client.receive(message.clone()).unwrap().is_empty());
            let actions = client.receive(result(2, json!({}))).unwrap();
            assert!(
                matches!(&actions[0],Action::Emit(Event::Session{id,resumed:true}) if id=="ses_1")
            );
            assert!(matches!(client.receive(message).unwrap().as_slice(),
                [Action::Emit(Event::Message{text})] if text=="answer"));
        }
    }

    #[test]
    fn ambiguous_model_and_foreign_completion_are_rejected() {
        let o = json!({"type":"select","id":"model","currentValue":"one"});
        assert!(model_option(&json!({"configOptions":[o,o]})).is_err());
        let mut c = running();
        assert!(matches!(
            c.receive(result(
                Phase::Prompt as u64,
                json!({"sessionId":"other","stopReason":"end_turn"})
            )),
            Err(Failure::Protocol)
        ));
    }

    #[test]
    fn explicit_model_must_be_advertised_and_confirmed_before_prompt() {
        let options = |current: &str| {
            json!({"sessionId":"ses_1","configOptions":[{
                "id":"model","type":"select","currentValue":current,
                "options":[{"group":"p","options":[{"value":"p/requested"}]}]
            }]})
        };
        let mut missing = begin(None, Some("p/missing"));
        missing.receive(init(json!({}))).unwrap();
        assert!(matches!(
            missing.receive(result(2, options("p/default"))),
            Err(Failure::Unsupported)
        ));
        for acknowledged in ["p/default", "p/requested"] {
            let mut client = begin(None, Some("p/requested"));
            client.receive(init(json!({}))).unwrap();
            let actions = client.receive(result(2, options("p/default"))).unwrap();
            assert_eq!(sent(&actions)["method"], "session/set_config_option");
            assert_eq!(
                sent(&actions)["params"],
                json!({"sessionId":"ses_1","configId":"model","value":"p/requested"})
            );
            let response = client.receive(result(3, options(acknowledged)));
            if acknowledged == "p/requested" {
                let actions = response.unwrap();
                assert_eq!(sent(&actions)["method"], "session/prompt");
                assert!(
                    matches!(&actions[0],Action::Emit(Event::SessionOptions { current_model:Some(id), model_choices, .. }) if id=="p/requested" && model_choices.contains(id))
                );
            } else {
                assert!(matches!(response, Err(Failure::Unsupported)));
            }
        }
    }

    #[test]
    fn one_shot_decisions_preserve_numeric_and_string_request_ids() {
        let mut client = running();
        for (id, allow, option) in [(json!(7), true, "one"), (json!("abc"), false, "no")] {
            let actions = client.receive(permission(id.clone())).unwrap();
            let [
                Action::Emit(Event::Approval {
                    id: key, summary, ..
                }),
            ] = &actions[..]
            else {
                panic!()
            };
            assert_eq!(summary, "execute: git status");
            let response = client.decide(key, allow).unwrap();
            assert_eq!(sent(&response)["id"], id);
            assert_eq!(
                sent(&response)["result"]["outcome"],
                json!({"outcome":"selected","optionId":option})
            );
            assert!(client.decide(key, true).is_err());
            assert!(client.receive(permission(id)).is_err());
        }
    }

    #[test]
    fn unsupported_permissions_and_foreign_sessions_fail_closed() {
        let mut client = running();
        for (i, (pointer, value)) in [
            ("/params/sessionId", "ses_other"),
            ("/params/toolCall/rawInput/command", "echo sk-secret"),
            ("/params/options/1/kind", "allow_always"),
            ("/params/options/1/optionId", "persistent"),
        ]
        .into_iter()
        .enumerate()
        {
            let mut request = permission(json!(i));
            *request.pointer_mut(pointer).unwrap() = json!(value);
            let actions = client.receive(request).unwrap();
            assert_eq!(
                sent(&actions)["result"]["outcome"],
                json!({"outcome":"cancelled"})
            );
            assert!(client.decide(&i.to_string(), true).is_err());
        }
    }

    #[test]
    fn execute_requires_the_presented_directory_and_no_hidden_arguments() {
        let mut client = running();
        for (idx, (key, value)) in [
            ("workdir", json!("/other")),
            ("workdir", json!(null)),
            ("cwd", json!("/other")),
            ("args", json!(["unseen"])),
            ("env", json!({"PATH":"/other"})),
            ("run_in_background", json!(true)),
        ]
        .into_iter()
        .enumerate()
        {
            let mut request = permission(json!(idx));
            request["params"]["toolCall"]["rawInput"][key] = value;
            let actions = client.receive(request).unwrap();
            assert_eq!(sent(&actions)["result"]["outcome"]["outcome"], "cancelled");
            assert!(client.decide(&idx.to_string(), true).is_err());
        }
        let mut request = permission(json!(7));
        request["params"]["toolCall"]["rawInput"]["workdir"] = json!("/project");
        assert!(matches!(
            client.receive(request).unwrap().as_slice(),
            [Action::Emit(Event::Approval { .. })]
        ));
    }

    #[test]
    fn cancellations_answer_outstanding_permissions() {
        let mut client = running();
        client.receive(permission(json!(0))).unwrap();
        client.receive(permission(json!(1))).unwrap();
        let withdrawn = client
            .receive(json!({"jsonrpc":"2.0","method":"$/cancel_request","params":{"requestId":0}}))
            .unwrap();
        assert_eq!(sent(&withdrawn)["id"], 0);
        assert!(client.decide("0", true).is_err());
        let actions = client.cancel();
        assert_eq!(sent(&actions)["method"], "session/cancel");
        assert_eq!(
            sent(&actions[1..])["result"]["outcome"]["outcome"],
            "cancelled"
        );
        assert!(client.decide("1", true).is_err());
    }

    #[test]
    fn reports_only_sanitized_updates_distinguishing_session_and_turn_usage() {
        let mut client = running();
        let tool = update(
            json!({"sessionUpdate":"tool_call","toolCallId":"t1","kind":"read",
            "rawInput":{"api_key":"sk-secret"},"title":"sk-secret"}),
        );
        assert!(matches!(client.receive(tool).unwrap().as_slice(),
            [Action::Emit(Event::Tool{id,name,phase})] if id=="t1" && name=="read" && *phase==ToolPhase::Pending));
        let retry = update(
            json!({"sessionUpdate":"session_info_update","_meta":{"opencode/retry":{
            "attempt":1,"error":{"message":"sk-secret"}}}}),
        );
        assert!(matches!(
            client.receive(retry).unwrap().as_slice(),
            [Action::Emit(Event::Reconnect { attempt: 1 })]
        ));
        let session_usage = update(json!({"sessionUpdate":"usage_update","used":30,"size":1000,
            "cost":{"currency":"USD","amount":0.12}}));
        assert!(matches!(client.receive(session_usage).unwrap().as_slice(),
            [Action::Emit(Event::Context{used:30,limit:1000}),Action::Emit(Event::Usage{scope,cost_usd:Some(0.12),input:None,..})]
            if *scope==UsageScope::Session));
        let done = result(
            4,
            json!({"stopReason":"end_turn","usage":{"inputTokens":3,"outputTokens":2,"totalTokens":5}}),
        );
        assert!(matches!(client.receive(done).unwrap().as_slice(),
            [Action::Emit(Event::Usage{scope,input:Some(3),output:Some(2),total:Some(5),cost_usd:None,..}),Action::Finish]
            if *scope==UsageScope::Turn));
    }

    #[test]
    fn rejects_wrong_responses_and_sanitizes_auth_errors() {
        let mut client = running();
        assert!(matches!(
            client.receive(result(2, json!({"sessionId":"ses_other"}))),
            Err(Failure::Protocol)
        ));
        assert!(matches!(
            client.receive(json!({"jsonrpc":"2.0","id":4,"error":{"code":-32000,
            "message":"sk-secret"}})),
            Err(Failure::Authentication)
        ));
    }
}
