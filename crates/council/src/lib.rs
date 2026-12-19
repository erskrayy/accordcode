pub mod persistence;
mod rounds;
mod state;

use std::{
    future::{Future, poll_fn},
    sync::{Arc, Mutex},
    task::Poll,
    time::Duration,
};

use accordcode_domain::{
    AccordError, Cancellation, CouncilDriver, CouncilEvent, CouncilPhase, CouncilSpec, ErrorKind,
    EventSink, FinishReason, ModelTransport, Result, StreamEvent, Task,
};
use state::failed;

pub use state::Checkpoint;

pub struct Council {
    transport: Arc<dyn ModelTransport>,
}

impl Council {
    pub fn new(transport: Arc<dyn ModelTransport>) -> Self {
        Self { transport }
    }

    /// Starts or resumes a run. Persist each snapshot atomically before returning from
    /// `save`. A failed stage pauses the run so the caller can explicitly retry it.
    pub async fn resume(
        &self,
        state: &mut Checkpoint,
        cancellation: Cancellation,
        emit: EventSink<'_, CouncilEvent>,
        save: &mut (dyn FnMut(&Checkpoint) -> Result<()> + Send),
    ) -> Result<()> {
        self.resume_with_progress(state, cancellation, emit, save, &mut |_| Ok(()))
            .await
    }

    /// Like `resume`, with a separate feed for tentative text before checkpointing.
    /// An empty text delta marks the start of each new member attempt.
    pub async fn resume_with_progress(
        &self,
        state: &mut Checkpoint,
        cancellation: Cancellation,
        emit: EventSink<'_, CouncilEvent>,
        save: &mut (dyn FnMut(&Checkpoint) -> Result<()> + Send),
        progress: EventSink<'_, CouncilEvent>,
    ) -> Result<()> {
        let mut sink_failed = false;
        let mut forward = |event| {
            let result = emit(event);
            sink_failed |= result.is_err();
            result
        };
        let result = async {
            state.validate()?;
            cancellation.check()?;
            save(state)?;
            forward(CouncilEvent::Started)?;
            let timeout = Duration::from_millis(state.spec.limits.timeout_ms);
            let mut tick = tokio::time::interval(Duration::from_millis(10));
            tokio::select! {
                biased;
                result = async {
                    loop {
                        tick.tick().await;
                        cancellation.check()?;
                    }
                } => result,
                result = tokio::time::timeout(timeout, self.discuss(state, &cancellation, &mut forward, save, progress)) => {
                    result.unwrap_or_else(|_| Err(failed("Council timed out")))
                }
            }
        }.await;

        if !sink_failed {
            let terminal = match &result {
                Ok(()) => CouncilEvent::Finished(state.spent.clone()),
                Err(error) if error.kind == ErrorKind::Cancelled => CouncilEvent::Cancelled,
                Err(error) => CouncilEvent::Error(error.clone()),
            };
            emit(terminal)?;
        }
        result
    }

    async fn discuss(
        &self,
        state: &mut Checkpoint,
        cancellation: &Cancellation,
        emit: EventSink<'_, CouncilEvent>,
        save: &mut (dyn FnMut(&Checkpoint) -> Result<()> + Send),
        progress: EventSink<'_, CouncilEvent>,
    ) -> Result<()> {
        let progress = Mutex::new(progress);
        let synthesis = state.stages.len() - 1;
        for stage in 0..=synthesis {
            cancellation.check()?;
            let pending: Vec<_> = state.stages[stage]
                .iter()
                .enumerate()
                .filter_map(|(index, answer)| answer.is_none().then_some(index))
                .collect();
            if pending.is_empty() {
                continue;
            }

            let tokens = (state.remaining() / pending.len() as u64)
                .min(u64::from(state.spec.limits.max_output_tokens_per_call))
                as u32;
            if tokens == 0 {
                return Err(failed("Insufficient Council token budget for the stage"));
            }
            let (phase, round) = match stage {
                0 => (CouncilPhase::Proposal, 0),
                stage if stage == synthesis => (CouncilPhase::Synthesis, 0),
                stage => (CouncilPhase::Critique, stage as u8),
            };

            // All requests use this stage's initial snapshot. At most four futures run,
            // and dropping the stage drops every outstanding transport request.
            let mut jobs: Vec<_> = pending
                .into_iter()
                .map(|member| {
                    let model = if stage == synthesis {
                        state.spec.leader.clone()
                    } else {
                        state.spec.participants[member].clone()
                    };
                    let request = rounds::request(state, stage, model.clone(), tokens);
                    let cancel = cancellation.clone();
                    let transport = self.transport.as_ref();
                    let progress = &progress;
                    let phase = phase.clone();
                    Some(Box::pin(async move {
                        let mut delta = |block_index, text| {
                            let mut progress = progress
                                .lock()
                                .map_err(|_| failed("Council progress sink failed"))?;
                            progress(CouncilEvent::Member {
                                phase: phase.clone(),
                                round,
                                model: model.clone(),
                                event: StreamEvent::TextDelta { block_index, text },
                            })
                        };
                        let (result, usage) = match delta(0, String::new()) {
                            Ok(()) => {
                                rounds::collect(transport, &request, cancel, &mut delta).await
                            }
                            Err(error) => (Err(error), Default::default()),
                        };
                        (member, model, result, usage)
                    }))
                })
                .collect();

            for _ in 0..jobs.len() {
                let (member, model, result, usage) = poll_fn(|cx| {
                    for slot in &mut jobs {
                        if let Some(job) = slot
                            && let Poll::Ready(value) = job.as_mut().poll(cx)
                        {
                            *slot = None;
                            return Poll::Ready(value);
                        }
                    }
                    Poll::Pending
                })
                .await;
                state.spent.input_tokens =
                    state.spent.input_tokens.saturating_add(usage.input_tokens);
                state.spent.output_tokens = state
                    .spent
                    .output_tokens
                    .saturating_add(usage.output_tokens);
                let event = match result {
                    Ok(answer) => {
                        let text = answer.text.clone();
                        state.stages[stage][member] = Some(answer);
                        Ok(text)
                    }
                    Err(error) => Err(error),
                };
                save(state)?;
                cancellation.check()?;
                let mut member_event = |event| {
                    emit(CouncilEvent::Member {
                        phase: phase.clone(),
                        round,
                        model: model.clone(),
                        event,
                    })
                };
                member_event(StreamEvent::Usage(usage))?;
                match event {
                    Ok(text) => {
                        member_event(StreamEvent::TextDelta {
                            block_index: 0,
                            text,
                        })?;
                        member_event(StreamEvent::Finished(FinishReason::Stop))?;
                    }
                    Err(error) => member_event(StreamEvent::Error(error))?,
                }
                state.check_budget()?;
            }

            if state.stages[stage].iter().any(Option::is_none) {
                return Err(failed(
                    "Council stage incomplete. Review member errors before retrying",
                ));
            }
            if stage != synthesis {
                emit(CouncilEvent::RoundCompleted { round })?;
            }
        }
        cancellation.check()?;
        let answer = state.stages[synthesis][0]
            .as_ref()
            .ok_or_else(|| AccordError::invalid("Council checkpoint has no synthesized plan"))?;
        emit(CouncilEvent::PlanReady {
            leader: state.spec.leader.clone(),
            plan: answer.text.clone(),
        })
    }
}

impl CouncilDriver for Council {
    fn run<'task>(
        &'task self,
        spec: &'task CouncilSpec,
        prompt: &'task str,
        cancellation: Cancellation,
        emit: EventSink<'task, CouncilEvent>,
    ) -> Task<'task, ()> {
        Box::pin(async move {
            let mut state = match Checkpoint::new(spec, prompt) {
                Ok(state) => state,
                Err(error) => {
                    emit(CouncilEvent::Error(error.clone()))?;
                    return Err(error);
                }
            };
            self.resume(&mut state, cancellation, emit, &mut |_| Ok(()))
                .await
        })
    }
}
