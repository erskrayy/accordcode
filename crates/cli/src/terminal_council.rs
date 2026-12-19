use accordcode_claude_bridge::CouncilUi;
use accordcode_connections::SecretToolStore;
use accordcode_domain::{AccordError, ConnectionId, ConnectionStore, ModelRef, Result};
use serde_json::{Value, json};

use crate::connections::Store;

const HELP: &str = "\
/council start <rounds> <id[:model]> <id[:model]> [id[:model] ...] -- <task>
    Use 2–4 participants and 1–2 rounds. The first participant leads.
    An ID without a model uses the connection's first configured model.
/council status
/council stop
/council resume
/council restore <discussion-id>
/council transcript [discussion-id]";

pub fn command(council: &mut CouncilUi<SecretToolStore>, store: &Store, input: &str) -> Result<()> {
    println!("{}", output(council, store, input)?);
    Ok(())
}

pub fn output(
    council: &mut CouncilUi<SecretToolStore>,
    store: &Store,
    input: &str,
) -> Result<String> {
    let (operation, rest) = input
        .trim()
        .split_once(char::is_whitespace)
        .unwrap_or((input.trim(), ""));
    let rest = rest.trim();
    let request = match (operation, rest) {
        ("", "") | ("help", "") => {
            return Ok(HELP.to_owned());
        }
        ("start", _) => start_request(store, rest)?,
        ("status", "") => json!({"op": "council_status"}),
        ("stop", "") => json!({"op": "council_stop"}),
        ("resume", "") => json!({"op": "council_resume"}),
        ("restore", id) if !id.is_empty() => json!({"op": "council_restore", "discussion_id": id}),
        ("transcript", "") => json!({"op": "council_transcript"}),
        ("transcript", id) => json!({"op": "council_transcript", "discussion_id": id}),
        _ => {
            return Err(AccordError::invalid(
                "Unknown Council command. Use /council help",
            ));
        }
    };
    let reply = council.dispatch(request.to_string().as_bytes())?;
    if let Some(transcript) = reply.get("transcript") {
        let formatted = serde_json::to_string_pretty(transcript)
            .map_err(|_| AccordError::invalid("Cannot format Council transcript"))?;
        return Ok(terminal_text(&formatted));
    }

    let mut lines = reply
        .get("council")
        .filter(|state| !state.is_null())
        .map_or_else(
            || vec!["No Council discussion selected".to_owned()],
            state_lines,
        );
    if let Some(ids) = reply
        .get("discussion_ids")
        .and_then(Value::as_array)
        .filter(|ids| !ids.is_empty())
    {
        lines.push("Saved discussions:".to_owned());
        lines.extend(
            ids.iter()
                .take(5)
                .filter_map(Value::as_str)
                .map(|id| format!("  {}", terminal_text(id))),
        );
    }
    Ok(lines.join("\n"))
}

fn start_request(store: &Store, input: &str) -> Result<Value> {
    let (setup, task) = input
        .split_once(" -- ")
        .ok_or_else(|| AccordError::invalid("Separate participants and task with --"))?;
    let mut arguments = setup.split_whitespace();
    let rounds = arguments
        .next()
        .and_then(|value| value.parse::<u8>().ok())
        .filter(|rounds| (1..=2).contains(rounds))
        .ok_or_else(|| AccordError::invalid("Council requires 1–2 rounds"))?;
    let participants = arguments
        .map(|argument| {
            let (id, model) = argument
                .split_once(':')
                .map_or((argument, None), |(id, model)| (id, Some(model)));
            let connection_id = ConnectionId::try_from(id.to_owned())?;
            let profile = store
                .get(&connection_id)?
                .ok_or_else(|| AccordError::invalid("Unknown Council connection ID"))?;
            let model_id = match model {
                Some(model) => model.to_owned(),
                None => profile
                    .model_ids
                    .first()
                    .cloned()
                    .ok_or_else(|| AccordError::invalid("Council connection has no models"))?,
            };
            Ok(ModelRef {
                connection_id,
                model_id,
            })
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(json!({
        "op": "council_start", "task": task.trim(), "participants": participants,
        "rounds": rounds, "leader": 0,
    }))
}

fn state_lines(state: &Value) -> Vec<String> {
    let mut lines = vec![format!(
        "{} · {} · {} {}",
        terminal_text(state["id"].as_str().unwrap_or("Council")),
        terminal_text(state["status"].as_str().unwrap_or("unknown")),
        terminal_text(state["phase"].as_str().unwrap_or("")),
        state["round"].as_u64().unwrap_or(0),
    )];
    if let Some(error) = state["error"].as_str() {
        lines.push(terminal_text(error));
    }
    if let Some(participants) = state["participants"].as_array() {
        for member in participants {
            let model = &member["model"];
            lines.push(format!(
                "{}:{} · {}",
                terminal_text(model["connection_id"].as_str().unwrap_or("")),
                terminal_text(model["model_id"].as_str().unwrap_or("")),
                terminal_text(member["status"].as_str().unwrap_or("unknown"))
            ));
            if let Some(text) = member["error"].as_str().or_else(|| member["text"].as_str()) {
                let tail = text
                    .char_indices()
                    .rev()
                    .nth(799)
                    .map_or(text, |(start, _)| &text[start..]);
                if !tail.is_empty() {
                    lines.push(terminal_text(tail));
                }
            }
        }
    }
    if let Some(summary) = state["summary"].as_str() {
        lines.push(format!("\n{}", terminal_text(summary)));
    }
    lines
}

fn terminal_text(text: &str) -> String {
    text.chars()
        .filter(|ch| !ch.is_control() || matches!(ch, '\n' | '\t'))
        .collect()
}
