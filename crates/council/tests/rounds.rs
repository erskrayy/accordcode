use std::{
    future::pending,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};

use accordcode_council::{Checkpoint, Council};
use accordcode_domain::{
    AccordError, Cancellation, ContentBlock, CouncilDriver, CouncilEvent, CouncilSpec, ErrorKind,
    EventSink, FinishReason, ModelTransport, NormalizedRequest, StreamEvent, Task, Usage,
};
use tokio::sync::Barrier;

fn spec() -> CouncilSpec {
    serde_json::from_str(include_str!(
        "../../../tests/fixtures/council/two-connections.json"
    ))
    .unwrap()
}

struct Discussion {
    barrier: Barrier,
    calls: AtomicUsize,
    fail_leader: AtomicBool,
}

impl ModelTransport for Discussion {
    fn stream<'a>(
        &'a self,
        request: &'a NormalizedRequest,
        _: Cancellation,
        emit: EventSink<'a, StreamEvent>,
    ) -> Task<'a, ()> {
        Box::pin(async move {
            self.calls.fetch_add(1, Ordering::Relaxed);
            assert!(request.tools.is_empty());
            let instruction = request.system.as_deref().unwrap();
            let content = &request.messages[0].content;
            let response = if instruction.starts_with("Propose") {
                assert_eq!(content.len(), 1);
                self.barrier.wait().await;
                "proposal"
            } else if instruction.starts_with("Critique") {
                assert_eq!(content.len(), 3);
                for block in &content[1..] {
                    assert!(
                        matches!(block, ContentBlock::Text { text } if text.ends_with("proposal"))
                    );
                }
                self.barrier.wait().await;
                "critique"
            } else {
                assert_eq!(request.model, spec().leader);
                assert_eq!(content.len(), 5);
                if self.fail_leader.swap(false, Ordering::Relaxed) {
                    return Err(AccordError {
                        kind: ErrorKind::Transport,
                        message: "leader failed".into(),
                    });
                }
                "draft"
            };
            emit(StreamEvent::TextDelta {
                block_index: 0,
                text: response.into(),
            })?;
            emit(StreamEvent::Usage(Usage {
                input_tokens: 10,
                output_tokens: 2,
                cached_input_tokens: 0,
                reasoning_tokens: None,
                cache_write_tokens: 0,
            }))?;
            emit(StreamEvent::Finished(FinishReason::Stop))
        })
    }
}

#[tokio::test]
async fn parallel_stages_pause_on_leader_failure_and_resume_from_checkpoint() {
    let fake = Arc::new(Discussion {
        barrier: Barrier::new(2),
        calls: AtomicUsize::new(0),
        fail_leader: AtomicBool::new(true),
    });
    let council = Council::new(fake.clone());
    let mut state = Checkpoint::new(&spec(), "Review a draft").unwrap();
    let mut snapshot = String::new();
    let mut events = Vec::new();
    let result = council
        .resume(
            &mut state,
            Cancellation::default(),
            &mut |event| {
                events.push(event);
                Ok(())
            },
            &mut |state| {
                snapshot = serde_json::to_string(state).unwrap();
                Ok(())
            },
        )
        .await;
    assert!(result.is_err());
    assert_eq!(fake.calls.load(Ordering::Relaxed), 5);
    assert!(events.iter().any(|e| matches!(
        e,
        CouncilEvent::Member {
            event: StreamEvent::Error(_),
            ..
        }
    )));
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, CouncilEvent::PlanReady { .. }))
    );

    events.clear();
    let mut restored: Checkpoint = serde_json::from_str(&snapshot).unwrap();
    council
        .resume(
            &mut restored,
            Cancellation::default(),
            &mut |event| {
                events.push(event);
                Ok(())
            },
            &mut |_| Ok(()),
        )
        .await
        .unwrap();
    assert_eq!(fake.calls.load(Ordering::Relaxed), 6);
    assert_eq!(restored.usage().input_tokens, 50);
    assert!(
        matches!(&events[events.len() - 2], CouncilEvent::PlanReady { plan, .. } if plan == "draft")
    );
}

struct Hanging(AtomicUsize);

struct InFlight<'a>(&'a AtomicUsize);

impl Drop for InFlight<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

impl ModelTransport for Hanging {
    fn stream<'a>(
        &'a self,
        _: &'a NormalizedRequest,
        _: Cancellation,
        _: EventSink<'a, StreamEvent>,
    ) -> Task<'a, ()> {
        Box::pin(async move {
            self.0.fetch_add(1, Ordering::Relaxed);
            let _guard = InFlight(&self.0);
            pending().await
        })
    }
}

#[tokio::test]
async fn deadline_drops_pending_requests() {
    let transport = Arc::new(Hanging(AtomicUsize::new(0)));
    let council = Council::new(transport.clone());
    let mut config = spec();
    config.limits.timeout_ms = 25;
    let result = council
        .run(&config, "task", Cancellation::default(), &mut |_| Ok(()))
        .await;
    assert_eq!(result.unwrap_err().message, "Council timed out");
    assert_eq!(transport.0.load(Ordering::Relaxed), 0);
}

#[tokio::test]
async fn cancel_drops_every_active_request() {
    let transport = Arc::new(Hanging(AtomicUsize::new(0)));
    let council = Council::new(transport.clone());
    let cancellation = Cancellation::default();
    let config = spec();
    let mut sink = |_| Ok(());
    let (result, ()) = tokio::join!(
        council.run(&config, "task", cancellation.clone(), &mut sink),
        async {
            for _ in 0..100 {
                if transport.0.load(Ordering::Relaxed) == 2 {
                    cancellation.cancel();
                    return;
                }
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
            panic!("both model calls must be active");
        },
    );
    assert_eq!(result.unwrap_err().kind, ErrorKind::Cancelled);
    assert_eq!(transport.0.load(Ordering::Relaxed), 0);
}

#[tokio::test]
async fn live_deltas_precede_committed_answers() {
    let council = Council::new(Arc::new(Discussion {
        barrier: Barrier::new(2),
        calls: AtomicUsize::new(0),
        fail_leader: AtomicBool::new(false),
    }));
    let mut checkpoint = Checkpoint::new(&spec(), "Review a draft").unwrap();
    let events = std::sync::Mutex::new(Vec::new());
    council
        .resume_with_progress(
            &mut checkpoint,
            Cancellation::default(),
            &mut |event| {
                events.lock().unwrap().push((false, event));
                Ok(())
            },
            &mut |_| Ok(()),
            &mut |event| {
                events.lock().unwrap().push((true, event));
                Ok(())
            },
        )
        .await
        .unwrap();

    let events = events.into_inner().unwrap();
    for (index, (live, event)) in events.iter().enumerate() {
        let CouncilEvent::Member {
            phase,
            model,
            event: StreamEvent::TextDelta { text, .. },
            ..
        } = event
        else {
            continue;
        };
        if !live {
            assert!(events[..index].iter().any(|(live, event)| {
                *live
                    && matches!(event, CouncilEvent::Member {
                    phase: earlier_phase,
                    model: earlier_model,
                    event: StreamEvent::TextDelta { text: earlier_text, .. },
                    ..
                } if earlier_phase == phase && earlier_model == model && earlier_text == text)
            }));
        }
    }
    assert_eq!(
        events
            .iter()
            .filter(|(live, event)| {
                *live
                    && matches!(event, CouncilEvent::Member {
                event: StreamEvent::TextDelta { text, .. }, ..
            } if !text.is_empty())
            })
            .count(),
        5
    );
}
