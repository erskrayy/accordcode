use accordcode_council::persistence::{HandoffStatus, SessionRecord, SessionStatus};
use accordcode_domain::{AccordError, Result};

pub(crate) fn begin(
    record: &mut SessionRecord,
    discussion_id: &str,
    retry_uncertain: bool,
    claude_session_id: Option<&str>,
) -> Result<()> {
    if record.id != discussion_id || record.status != SessionStatus::Ready {
        return Err(AccordError::invalid(
            "Select a completed Council discussion",
        ));
    }
    match record.handoff {
        HandoffStatus::Confirmed => {
            return Err(AccordError::invalid(
                "Council draft insertion is already confirmed",
            ));
        }
        HandoffStatus::Started if !retry_uncertain => {
            return Err(AccordError::invalid(
                "Draft insertion is uncertain. Check Claude and explicitly choose whether to retry.",
            ));
        }
        _ => {}
    }
    record.handoff = HandoffStatus::Started;
    if let Some(id) = claude_session_id {
        record.claude_session_id = Some(id.to_owned());
    }
    Ok(())
}

pub(crate) fn confirm(
    record: &mut SessionRecord,
    discussion_id: &str,
    handoff_id: &str,
) -> Result<()> {
    if record.id != discussion_id
        || record.handoff_id() != handoff_id
        || record.handoff == HandoffStatus::None
    {
        return Err(AccordError::invalid("Unknown Council draft handoff"));
    }
    record.handoff = HandoffStatus::Confirmed;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use accordcode_council::Checkpoint;

    #[test]
    fn uncertain_handoff_requires_explicit_retry_and_confirmed_cannot_repeat() {
        let spec = serde_json::from_str(include_str!(
            "../../../tests/fixtures/council/two-connections.json"
        ))
        .unwrap();
        let mut record = SessionRecord {
            id: "discussion".into(),
            checkpoint: Checkpoint::new(&spec, "task").unwrap(),
            status: SessionStatus::Ready,
            summary: Some("plan".into()),
            claude_session_id: None,
            handoff: HandoffStatus::None,
        };
        begin(&mut record, "discussion", false, Some("claude-id")).unwrap();
        let id = record.handoff_id();
        assert!(begin(&mut record, "discussion", false, None).is_err());
        assert!(confirm(&mut record, "discussion", "wrong-id").is_err());
        begin(&mut record, "discussion", true, None).unwrap();
        assert_eq!(record.handoff_id(), id);
        confirm(&mut record, "discussion", &id).unwrap();
        confirm(&mut record, "discussion", &id).unwrap();
        assert!(begin(&mut record, "discussion", true, None).is_err());
    }
}
