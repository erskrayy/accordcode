use accordcode_domain::FinishReason;

use crate::{
    Event, Failure, Sink,
    protocol::{looks_sensitive, possible_prefix},
};

/// Do not pass through arbitrary frames, stderr or tool payloads. Also mask
/// common credential forms in assistant text even across delta boundaries.
/// This is defense in depth, not a classifier for arbitrary project secrets.
pub(crate) struct Output<'a> {
    sink: Sink<'a>,
    pending: String,
    redact_line: bool,
    failed: bool,
}

impl<'a> Output<'a> {
    pub fn new(sink: Sink<'a>) -> Self {
        Self {
            sink,
            pending: String::new(),
            redact_line: false,
            failed: false,
        }
    }

    fn deliver(&mut self, event: Event) -> Result<(), Failure> {
        if self.failed {
            return Err(Failure::Disconnected);
        }
        (self.sink)(event).inspect_err(|_| self.failed = true)
    }

    fn flush_word(&mut self, text: &mut String) {
        if !self.redact_line && !self.pending.is_empty() {
            if looks_sensitive(&self.pending)
                || self.pending.eq_ignore_ascii_case("bearer")
                || self.pending.eq_ignore_ascii_case("-----begin")
            {
                text.push_str("[redacted]");
                self.redact_line = true;
            } else {
                text.push_str(&self.pending);
            }
        }
        self.pending.clear();
    }

    pub fn send(&mut self, event: Event) -> Result<(), Failure> {
        let Event::Message { text } = event else {
            return self.deliver(event);
        };
        let mut safe = String::new();
        for ch in text.chars() {
            if ch.is_whitespace() {
                self.flush_word(&mut safe);
                if ch == '\n' {
                    self.redact_line = false;
                }
                if !self.redact_line {
                    safe.push(ch);
                }
            } else if !self.redact_line && !ch.is_control() {
                self.pending.push(ch);
                if self.pending.len() > 64 * 1024 {
                    return Err(Failure::Protocol);
                }
            }
        }
        if !self.pending.is_empty() && !possible_prefix(&self.pending) {
            self.flush_word(&mut safe);
        }
        if !safe.is_empty() {
            self.deliver(Event::Message { text: safe })?;
        }
        Ok(())
    }

    pub fn finish(&mut self, result: Result<Option<FinishReason>, Failure>) -> Result<(), Failure> {
        let mut text = String::new();
        self.flush_word(&mut text);
        if !text.is_empty() {
            self.deliver(Event::Message { text })?;
        }
        match result {
            Ok(reason) => self.deliver(Event::Finished { reason }),
            Err(Failure::Cancelled) => self.deliver(Event::Cancelled),
            Err(code) => self.deliver(Event::Error { code }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_markers_are_masked_and_regular_text_streams() {
        for sensitive in [
            "sk-fixture-key",
            "Bearer fixture",
            "ghp_fixture",
            "password=fixture",
            "glpat-fixture",
            "X-API-Key=fixture",
            "client_secret=fixture",
            "Cookie: fixture",
            "token\": \"fixture\"",
        ] {
            for split in 0..=sensitive.len() {
                let mut pieces = Vec::new();
                let mut sink = |e| {
                    if let Event::Message { text } = e {
                        pieces.push(text);
                    }
                    Ok(())
                };
                let mut out = Output::new(&mut sink);
                for piece in [
                    "hello",
                    " task-run ",
                    &sensitive[..split],
                    &sensitive[split..],
                    "\n世界",
                ] {
                    out.send(Event::Message { text: piece.into() }).unwrap();
                }
                out.finish(Ok(None)).unwrap();
                assert_eq!(pieces[0], "hello");
                assert_eq!(
                    pieces.concat(),
                    "hello task-run [redacted]\n世界",
                    "{sensitive} split {split}"
                );
            }
        }
    }
}
