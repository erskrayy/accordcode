//! Additional boundary for a private structured consumer. The credential stays
//! with the connection lease, even when the server reflects it in a success SSE.

use accordcode_domain::{EventSink, Result, StreamEvent};

use crate::transport::failure;

pub enum TransportUpdate {
    Retry,
    Thinking,
    Stream(StreamEvent),
}

pub(super) enum Delivery<'a> {
    Normal(EventSink<'a, StreamEvent>),
    Private(EventSink<'a, TransportUpdate>),
}

impl Delivery<'_> {
    pub fn retry(&mut self) -> Result<()> {
        if let Self::Private(send) = self {
            send(TransportUpdate::Retry)?;
        }
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct Guard {
    // The desktop joins text across content blocks. Withhold an ambiguous
    // suffix across *all* blocks so split keys cannot be reassembled there.
    pending: String,
    last_block: u32,
}

impl Guard {
    pub fn deliver(
        &mut self,
        output: &mut Delivery<'_>,
        key: &[u8],
        mut event: StreamEvent,
    ) -> Result<()> {
        let send = match output {
            Delivery::Normal(send) => return send(event),
            Delivery::Private(send) => send,
        };
        let key = std::str::from_utf8(key).map_err(|_| failure("Invalid credential"))?;
        let withheld = || failure("Credential in provider response");
        match &mut event {
            StreamEvent::TextDelta { block_index, text } => {
                self.last_block = *block_index;
                text.insert_str(0, &self.pending);
                self.pending.clear();
                if text.contains(key) {
                    return Err(withheld());
                }
                // Keys are nonempty printable ASCII. Only a suffix which could
                // become the full credential must wait for the next delta.
                if let Some(n) = (1..=text.len().min(key.len() - 1))
                    .rev()
                    .find(|n| text.ends_with(&key[..*n]))
                {
                    self.pending = text.split_off(text.len() - n);
                }
                if text.is_empty() {
                    return Ok(());
                }
            }
            StreamEvent::ReasoningDelta { .. } | StreamEvent::VendorReasoningDelta { .. } => {
                return send(TransportUpdate::Thinking);
            }
            StreamEvent::ToolInputDelta { .. } => return Ok(()),
            StreamEvent::ToolStart { id, name, .. } if id.contains(key) || name.contains(key) => {
                return Err(withheld());
            }
            StreamEvent::Finished(_) if !self.pending.is_empty() => {
                send(TransportUpdate::Stream(StreamEvent::TextDelta {
                    block_index: self.last_block,
                    text: std::mem::take(&mut self.pending),
                }))?;
            }
            _ => {}
        }
        send(TransportUpdate::Stream(event))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_stream_checks_across_text_blocks_and_omits_sensitive_payloads() {
        let mut guard = Guard::default();
        let mut events = vec![];
        let mut emit = |event| {
            events.push(event);
            Ok(())
        };
        let mut output = Delivery::Private(&mut emit);
        for event in [
            StreamEvent::TextDelta {
                block_index: 0,
                text: "answer fixt".into(),
            },
            StreamEvent::ReasoningDelta {
                block_index: 1,
                text: "hidden".into(),
            },
            StreamEvent::ToolInputDelta {
                block_index: 2,
                partial_json: "hidden".into(),
            },
        ] {
            guard.deliver(&mut output, b"fixture-key", event).unwrap();
        }
        assert!(
            guard
                .deliver(
                    &mut output,
                    b"fixture-key",
                    StreamEvent::TextDelta {
                        block_index: 3,
                        text: "ure-key".into()
                    }
                )
                .is_err()
        );
        assert!(
            matches!(events.as_slice(),[TransportUpdate::Stream(StreamEvent::TextDelta {text,..}), TransportUpdate::Thinking] if text=="answer ")
        );
    }
}
