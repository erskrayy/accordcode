use accordcode_domain::{AccordError, CouncilPhase, CouncilSpec, ErrorKind, Result, Usage};
use serde::{Deserialize, Serialize};

pub(crate) const MAX_ANSWER_BYTES: usize = 32 * 1024;
pub(crate) const MAX_PROMPT_BYTES: usize = 32 * 1024;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Answer {
    pub text: String,
    pub usage: Usage,
}

/// Contains the task and model replies. Store it as private session data.
#[derive(Clone, Serialize, Deserialize)]
pub struct Checkpoint {
    pub(crate) spec: CouncilSpec,
    pub(crate) prompt: String,
    pub(crate) stages: Vec<Vec<Option<Answer>>>,
    pub(crate) spent: Usage,
}

impl Checkpoint {
    pub fn new(spec: &CouncilSpec, prompt: &str) -> Result<Self> {
        spec.validate()?;
        if prompt.trim().is_empty() || prompt.len() > MAX_PROMPT_BYTES {
            return Err(AccordError::invalid(
                "Council task must contain 1–32768 bytes of text",
            ));
        }
        let mut stages = vec![vec![None; spec.participants.len()]; usize::from(spec.rounds) + 1];
        stages.push(vec![None]);
        Ok(Self {
            spec: spec.clone(),
            prompt: prompt.into(),
            stages,
            spent: Usage::default(),
        })
    }

    pub(crate) fn validate(&self) -> Result<()> {
        let expected = Self::new(&self.spec, &self.prompt)?;
        let mut input = 0u64;
        let mut output = 0u64;
        let mut incomplete = false;
        if self.stages.len() != expected.stages.len() {
            return Err(AccordError::invalid("Invalid Council checkpoint"));
        }
        for (stage, shape) in self.stages.iter().zip(&expected.stages) {
            if stage.len() != shape.len() || (incomplete && stage.iter().any(Option::is_some)) {
                return Err(AccordError::invalid("Invalid Council checkpoint"));
            }
            for answer in stage.iter().flatten() {
                if answer.text.trim().is_empty()
                    || answer.text.len() > MAX_ANSWER_BYTES
                    || answer.usage.output_tokens
                        > u64::from(self.spec.limits.max_output_tokens_per_call)
                {
                    return Err(AccordError::invalid("Invalid Council checkpoint answer"));
                }
                input = input.saturating_add(answer.usage.input_tokens);
                output = output.saturating_add(answer.usage.output_tokens);
            }
            incomplete |= stage.iter().any(Option::is_none);
        }
        if input > self.spent.input_tokens || output > self.spent.output_tokens {
            return Err(AccordError::invalid("Invalid Council checkpoint usage"));
        }
        self.check_budget()
    }

    pub fn spec(&self) -> &CouncilSpec {
        &self.spec
    }

    pub fn task(&self) -> &str {
        &self.prompt
    }

    pub fn usage(&self) -> &Usage {
        &self.spent
    }

    /// Phase and round of the first unfinished stage, or synthesis when complete.
    pub fn progress_phase(&self) -> (CouncilPhase, u8) {
        let synthesis = self.stages.len() - 1;
        let stage = self
            .stages
            .iter()
            .position(|answers| answers.iter().any(Option::is_none))
            .unwrap_or(synthesis);
        match stage {
            0 => (CouncilPhase::Proposal, 0),
            stage if stage == synthesis => (CouncilPhase::Synthesis, 0),
            stage => (CouncilPhase::Critique, stage as u8),
        }
    }

    pub(crate) fn remaining(&self) -> u64 {
        self.spec
            .limits
            .max_total_tokens
            .saturating_sub(self.total())
    }

    fn total(&self) -> u64 {
        self.spent
            .input_tokens
            .saturating_add(self.spent.output_tokens)
    }

    pub(crate) fn check_budget(&self) -> Result<()> {
        if self.total() > self.spec.limits.max_total_tokens {
            return Err(failed("Council token budget exceeded"));
        }
        Ok(())
    }
}

pub(crate) fn failed(message: &str) -> AccordError {
    AccordError {
        kind: ErrorKind::Transport,
        message: message.into(),
    }
}
