use accordcode_domain::Result;

use crate::transport::invalid_stream;

const MAX_EVENT_BYTES: usize = 1024 * 1024;

pub(crate) struct Frame {
    pub event: String,
    pub data: String,
}

#[derive(Default)]
pub(crate) struct SseDecoder {
    line: Vec<u8>,
    event: String,
    data: Vec<String>,
    size: usize,
    after_cr: bool,
    started: bool,
}

impl SseDecoder {
    pub fn push(&mut self, bytes: &[u8]) -> Vec<Result<Frame>> {
        let mut frames = Vec::new();
        for &byte in bytes {
            if self.after_cr && byte == b'\n' {
                self.after_cr = false;
                continue;
            }
            self.after_cr = byte == b'\r';
            if byte == b'\r' || byte == b'\n' {
                match self.line() {
                    Ok(Some(frame)) => frames.push(Ok(frame)),
                    Ok(None) => {}
                    Err(error) => {
                        frames.push(Err(error));
                        break;
                    }
                }
            } else {
                if self.size + self.line.len() >= MAX_EVENT_BYTES {
                    frames.push(Err(invalid_stream()));
                    break;
                }
                self.line.push(byte);
            }
        }
        frames
    }

    fn line(&mut self) -> Result<Option<Frame>> {
        let bytes = std::mem::take(&mut self.line);
        let mut line = std::str::from_utf8(&bytes).map_err(|_| invalid_stream())?;
        if !self.started {
            line = line.strip_prefix('\u{feff}').unwrap_or(line);
            self.started = true;
        }
        let mut frame = None;
        if line.is_empty() {
            if !self.data.is_empty() {
                frame = Some(Frame {
                    event: std::mem::take(&mut self.event),
                    data: self.data.join("\n"),
                });
                self.data.clear();
            }
            self.event.clear();
            self.size = 0;
        } else if !line.starts_with(':') {
            let (field, value) = line.split_once(':').unwrap_or((line, ""));
            let value = value.strip_prefix(' ').unwrap_or(value);
            match field {
                "event" => self.event = value.to_owned(),
                "data" => {
                    self.size += value.len() + 1;
                    self.data.push(value.to_owned());
                }
                _ => {}
            }
        }
        Ok(frame)
    }

    pub fn eof(&self) -> Result<()> {
        if !self.line.is_empty() || !self.data.is_empty() || !self.event.is_empty() {
            return Err(invalid_stream());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_byte_split_multiline_bom_and_crlf() {
        let input = "\u{feff}: comment\r\nevent: sample\r\ndata: {\r\ndata: \"text\": \"Привет 🌍\"}\r\n\r\n";
        for split in 0..=input.len() {
            let mut decoder = SseDecoder::default();
            let mut frames = decoder
                .push(&input.as_bytes()[..split])
                .into_iter()
                .collect::<Result<Vec<_>>>()
                .unwrap();
            frames.extend(
                decoder
                    .push(&input.as_bytes()[split..])
                    .into_iter()
                    .collect::<Result<Vec<_>>>()
                    .unwrap(),
            );
            decoder.eof().unwrap();
            assert_eq!(frames.len(), 1);
            assert_eq!(frames[0].event, "sample");
            assert_eq!(frames[0].data, "{\n\"text\": \"Привет 🌍\"}");
        }
        let mut decoder = SseDecoder::default();
        assert!(decoder.push(b"data: \xff\n\n")[0].is_err());
        let mut decoder = SseDecoder::default();
        assert!(decoder.push(b"data: {}\n").is_empty());
        assert!(decoder.eof().is_err());
        assert!(decoder.push(&vec![b'x'; MAX_EVENT_BYTES + 1])[0].is_err());
    }
}
