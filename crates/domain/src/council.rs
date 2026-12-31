use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use crate::{AccordError, ModelRef, Result, StreamEvent, Usage};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CouncilLimits {
    pub max_output_tokens_per_call: u32,
    pub max_total_tokens: u64,
    pub timeout_ms: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CouncilSpec {
    pub participants: Vec<ModelRef>,
    pub leader: ModelRef,
    pub rounds: u8,
    pub limits: CouncilLimits,
}

impl CouncilSpec {
    pub fn validate(&self) -> Result<()> {
        if !(2..=4).contains(&self.participants.len()) || !(1..=2).contains(&self.rounds) {
            return Err(AccordError::invalid(
                "Council requires 2–4 participants and 1–2 critique rounds",
            ));
        }
        let unique: HashSet<_> = self.participants.iter().collect();
        if unique.len() != self.participants.len() || !unique.contains(&self.leader) {
            return Err(AccordError::invalid(
                "Council participants must be distinct and include the leader",
            ));
        }
        for participant in &self.participants {
            participant.validate()?;
        }
        if self.limits.max_output_tokens_per_call == 0
            || self.limits.max_total_tokens == 0
            || self.limits.timeout_ms == 0
        {
            return Err(AccordError::invalid("Council limits must be positive"));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CouncilPhase {
    Proposal,
    Critique,
    Synthesis,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
pub enum CouncilEvent {
    Started,
    Member {
        phase: CouncilPhase,
        round: u8,
        model: ModelRef,
        event: StreamEvent,
    },
    RoundCompleted {
        round: u8,
    },
    PlanReady {
        leader: ModelRef,
        plan: String,
    },
    Finished(Usage),
    Error(AccordError),
    Cancelled,
}
