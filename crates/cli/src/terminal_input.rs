use std::{
    io::{self, Write},
    os::fd::AsFd,
    time::Duration,
};

use ratatui::crossterm::{
    event::{KeyCode, KeyEvent, KeyModifiers},
    terminal::supports_keyboard_enhancement,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MouseButton {
    Left,
    Middle,
    Right,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MouseKind {
    Down(MouseButton),
    Up(MouseButton),
    Drag(MouseButton),
    ScrollUp,
    ScrollDown,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MouseInput {
    pub kind: MouseKind,
    pub column: u16,
    pub row: u16,
    pub modifiers: KeyModifiers,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InputEvent {
    Key(KeyEvent),
    Paste(String),
    Mouse(MouseInput),
}

#[derive(Default)]
pub struct InputParser {
    buffer: Vec<u8>,
    paste: bool,
    paste_buffer: Vec<u8>,
}

impl InputParser {
    pub fn needs_more_input(&self) -> bool {
        !self.buffer.is_empty() || self.paste
    }

    pub fn flush_escape(&mut self) -> Vec<InputEvent> {
        let mut events = Vec::new();
        if !self.paste && self.buffer == [0x1b] {
            self.buffer.clear();
            events.push(InputEvent::Key(KeyEvent::new(
                KeyCode::Esc,
                KeyModifiers::NONE,
            )));
        }
        events
    }

    pub fn push(&mut self, bytes: &[u8]) -> Vec<InputEvent> {
        self.buffer.extend_from_slice(bytes);
        let mut events = Vec::new();
        loop {
            if self.paste {
                if let Some(end) = find_subslice(&self.buffer, b"\x1b[201~") {
                    self.paste_buffer.extend_from_slice(&self.buffer[..end]);
                    self.buffer.drain(..end + 6);
                    let text = String::from_utf8_lossy(&self.paste_buffer).into_owned();
                    self.paste_buffer.clear();
                    self.paste = false;
                    events.push(InputEvent::Paste(text));
                    continue;
                }
                // Keep a possible partial end-marker at the tail.
                let keep = 6.min(self.buffer.len());
                let split = self.buffer.len() - keep;
                self.paste_buffer.extend_from_slice(&self.buffer[..split]);
                self.buffer.drain(..split);
                break;
            }
            if self.buffer.is_empty() {
                break;
            }
            match self.parse_one() {
                ParseOutcome::Event(event, consumed) => {
                    self.buffer.drain(..consumed);
                    events.push(event);
                }
                ParseOutcome::NeedMore => break,
                ParseOutcome::Ignore(consumed) => {
                    self.buffer.drain(..consumed);
                }
                ParseOutcome::StartPaste(consumed) => {
                    self.buffer.drain(..consumed);
                    self.paste = true;
                }
            }
        }
        events
    }

    fn parse_one(&mut self) -> ParseOutcome {
        let bytes = &self.buffer;
        let first = bytes[0];
        if first == 0 {
            return ParseOutcome::Ignore(1);
        }
        if first == 0x1b {
            if bytes.len() == 1 {
                return ParseOutcome::NeedMore;
            }
            if matches!(bytes[1], b'O' | b']' | b'[') {
                let end = match bytes[1] {
                    b'O' => 3.min(bytes.len()),
                    b']' => bytes
                        .windows(2)
                        .position(|w| w == b"\x1b\\" || w[0] == 7)
                        .unwrap_or(bytes.len()),
                    _ => bytes
                        .iter()
                        .enumerate()
                        .skip(2)
                        .find(|(_, b)| **b >= 0x40)
                        .map_or(bytes.len(), |(i, _)| i),
                };
                if let Some(n) = bytes[..end].iter().position(|b| *b == 3) {
                    return ParseOutcome::Ignore(n);
                }
            }
            if bytes[1] == b'[' {
                return self.parse_csi();
            }
            if bytes[1] == b'O' {
                if bytes.len() < 3 {
                    return ParseOutcome::NeedMore;
                }
                let code = match bytes[2] {
                    b'P' => KeyCode::F(1),
                    b'Q' => KeyCode::F(2),
                    b'R' => KeyCode::F(3),
                    b'S' => KeyCode::F(4),
                    b'A' => KeyCode::Up,
                    b'B' => KeyCode::Down,
                    b'C' => KeyCode::Right,
                    b'D' => KeyCode::Left,
                    b'H' => KeyCode::Home,
                    b'F' => KeyCode::End,
                    _ => return ParseOutcome::Ignore(3),
                };
                return ParseOutcome::Event(
                    InputEvent::Key(KeyEvent::new(code, KeyModifiers::NONE)),
                    3,
                );
            }
            // An interrupt immediately after Escape is a separate key, not Alt+Ctrl+C.
            if bytes[1] == 0x03 {
                return ParseOutcome::Event(
                    InputEvent::Key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)),
                    1,
                );
            }
            if bytes[1] == 0x1b {
                return ParseOutcome::Event(
                    InputEvent::Key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)),
                    1,
                );
            }
            if bytes[1] == b']' {
                // OSC reply from terminal; skip until BEL or ST.
                if let Some(bel) = bytes.iter().position(|byte| *byte == 0x07) {
                    return ParseOutcome::Ignore(bel + 1);
                }
                if let Some(end) = find_subslice(bytes, b"\x1b\\") {
                    return ParseOutcome::Ignore(end + 2);
                }
                return ParseOutcome::NeedMore;
            }
            // Alt + char or control sequence
            if let Some((ch, len)) = decode_utf8(&bytes[1..]) {
                return ParseOutcome::Event(
                    InputEvent::Key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::ALT)),
                    1 + len,
                );
            }
            return ParseOutcome::NeedMore;
        }
        if first == 0x0d {
            return ParseOutcome::Event(
                InputEvent::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
                1,
            );
        }
        if first == 0x0a {
            // Ctrl+J (newline fallback)
            return ParseOutcome::Event(
                InputEvent::Key(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::CONTROL)),
                1,
            );
        }
        if first == 0x09 {
            return ParseOutcome::Event(
                InputEvent::Key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE)),
                1,
            );
        }
        if first == 0x7f || first == 0x08 {
            return ParseOutcome::Event(
                InputEvent::Key(KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE)),
                1,
            );
        }
        if first < 0x20 {
            let ch = char::from_u32(u32::from(first - 1 + b'a')).unwrap_or('?');
            return ParseOutcome::Event(
                InputEvent::Key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::CONTROL)),
                1,
            );
        }
        if first == 0x7e {
            return ParseOutcome::Event(
                InputEvent::Key(KeyEvent::new(KeyCode::Char('~'), KeyModifiers::NONE)),
                1,
            );
        }
        match decode_utf8(bytes) {
            Some((ch, len)) => {
                let modifiers = if ch.is_uppercase() && false {
                    KeyModifiers::SHIFT
                } else {
                    KeyModifiers::NONE
                };
                ParseOutcome::Event(
                    InputEvent::Key(KeyEvent::new(KeyCode::Char(ch), modifiers)),
                    len,
                )
            }
            None => ParseOutcome::NeedMore,
        }
    }

    fn parse_csi(&self) -> ParseOutcome {
        let bytes = &self.buffer;
        // Find final byte in 0x40..=0x7e after ESC [
        let mut end = None;
        for (index, byte) in bytes.iter().enumerate().skip(2) {
            if (0x40..=0x7e).contains(byte) {
                end = Some(index);
                break;
            }
        }
        let Some(end) = end else {
            if bytes.len() > 4096 {
                return ParseOutcome::Ignore(bytes.len());
            }
            return ParseOutcome::NeedMore;
        };
        let final_byte = bytes[end];
        let params = String::from_utf8_lossy(&bytes[2..end]).into_owned();
        let consumed = end + 1;
        if final_byte == b'~' {
            let numbers: Vec<u32> = params
                .split(';')
                .filter_map(|part| part.split(':').next().and_then(|v| v.parse().ok()))
                .collect();
            if numbers.first() == Some(&200) {
                return ParseOutcome::StartPaste(consumed);
            }
            if numbers.first() == Some(&201) {
                return ParseOutcome::Ignore(consumed);
            }
            if numbers.first() == Some(&27) && numbers.len() >= 3 {
                // xterm modifyOtherKeys: CSI 27 ; modifier ; code ~
                let modifier = numbers[1];
                let code = numbers[2];
                let modifiers = parse_modifier(modifier);
                if let Some(key) = key_from_codepoint(code, modifiers) {
                    return ParseOutcome::Event(InputEvent::Key(key), consumed);
                }
                return ParseOutcome::Ignore(consumed);
            }
            let modifier = numbers.get(1).copied().unwrap_or(1);
            let modifiers = parse_modifier(modifier);
            let key = match numbers.first().copied().unwrap_or(0) {
                1 | 7 => KeyCode::Home,
                2 => KeyCode::Insert,
                3 => KeyCode::Delete,
                4 | 8 => KeyCode::End,
                5 => KeyCode::PageUp,
                6 => KeyCode::PageDown,
                11..=15 => KeyCode::F((numbers[0] - 10) as u8),
                17..=21 => KeyCode::F((numbers[0] - 11) as u8),
                23..=26 => KeyCode::F((numbers[0] - 12) as u8),
                28..=29 => KeyCode::F((numbers[0] - 13) as u8),
                31..=34 => KeyCode::F((numbers[0] - 14) as u8),
                _ => return ParseOutcome::Ignore(consumed),
            };
            return ParseOutcome::Event(InputEvent::Key(KeyEvent::new(key, modifiers)), consumed);
        }
        if final_byte == b'Z' {
            return ParseOutcome::Event(
                InputEvent::Key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT)),
                consumed,
            );
        }
        if final_byte == b'u' {
            // Kitty keyboard protocol: CSI code[:alts] ; mods[:kind] ; text u
            let mut parts = params.split(';');
            let codepart = parts.next().unwrap_or("");
            let Some(code) = codepart
                .split(':')
                .next()
                .and_then(|value| value.parse::<u32>().ok())
            else {
                return ParseOutcome::Ignore(consumed);
            };
            let modpart = parts.next().unwrap_or("");
            let mut modparts = modpart.split(':');
            let modifier: u32 = modparts
                .next()
                .and_then(|value| value.parse().ok())
                .unwrap_or(1);
            let kind: u32 = modparts
                .next()
                .and_then(|value| value.parse().ok())
                .unwrap_or(1);
            if kind == 3 {
                return ParseOutcome::Ignore(consumed);
            }
            let modifiers = parse_modifier(modifier);
            if let Some(key) = key_from_codepoint(code, modifiers) {
                if kind == 2 && false {
                    // repeat events are treated as presses
                }
                return ParseOutcome::Event(InputEvent::Key(key), consumed);
            }
            return ParseOutcome::Ignore(consumed);
        }
        if final_byte == b'M' || final_byte == b'm' {
            if let Some(stripped) = params.strip_prefix('<') {
                let numbers: Vec<u16> = stripped
                    .split(';')
                    .filter_map(|part| part.parse().ok())
                    .collect();
                if numbers.len() >= 3 {
                    return ParseOutcome::Event(
                        InputEvent::Mouse(sgr_mouse(
                            numbers[0],
                            numbers[1],
                            numbers[2],
                            final_byte == b'M',
                        )),
                        consumed,
                    );
                }
            }
            return ParseOutcome::Ignore(consumed);
        }
        if final_byte == b'Z' {
            return ParseOutcome::Event(
                InputEvent::Key(KeyEvent::new(KeyCode::Char('Z'), KeyModifiers::SHIFT)),
                consumed,
            );
        }
        let modifier = params
            .split(';')
            .nth(1)
            .and_then(|value| value.split(':').next())
            .and_then(|value| value.parse::<u32>().ok())
            .unwrap_or(1);
        let modifiers = parse_modifier(modifier);
        let key = match final_byte {
            b'A' => KeyCode::Up,
            b'B' => KeyCode::Down,
            b'C' => KeyCode::Right,
            b'D' => KeyCode::Left,
            b'H' => KeyCode::Home,
            b'F' => KeyCode::End,
            b'P' => KeyCode::F(1),
            b'Q' => KeyCode::F(2),
            b'R' => KeyCode::F(3),
            b'S' => KeyCode::F(4),
            _ => return ParseOutcome::Ignore(consumed),
        };
        ParseOutcome::Event(InputEvent::Key(KeyEvent::new(key, modifiers)), consumed)
    }
}

enum ParseOutcome {
    Event(InputEvent, usize),
    Ignore(usize),
    StartPaste(usize),
    NeedMore,
}

fn parse_modifier(value: u32) -> KeyModifiers {
    let bits = value.saturating_sub(1);
    let mut modifiers = KeyModifiers::NONE;
    if bits & 1 != 0 {
        modifiers |= KeyModifiers::SHIFT;
    }
    if bits & 2 != 0 {
        modifiers |= KeyModifiers::ALT;
    }
    if bits & 4 != 0 {
        modifiers |= KeyModifiers::CONTROL;
    }
    if bits & 8 != 0 {
        modifiers |= KeyModifiers::SUPER;
    }
    modifiers
}

fn key_from_codepoint(code: u32, modifiers: KeyModifiers) -> Option<KeyEvent> {
    let key = match code {
        13 => KeyCode::Enter,
        9 => {
            if modifiers.contains(KeyModifiers::SHIFT) {
                KeyCode::BackTab
            } else {
                KeyCode::Tab
            }
        }
        27 => KeyCode::Esc,
        127 | 8 => KeyCode::Backspace,
        32..=126 => KeyCode::Char(char::from_u32(code)?),
        _ => KeyCode::Char(char::from_u32(code)?),
    };
    Some(KeyEvent::new(key, modifiers))
}

fn sgr_mouse(button: u16, x: u16, y: u16, press: bool) -> MouseInput {
    let modifiers = {
        let mut mods = KeyModifiers::NONE;
        if button & 4 != 0 {
            mods |= KeyModifiers::SHIFT;
        }
        if button & 8 != 0 {
            mods |= KeyModifiers::ALT;
        }
        if button & 16 != 0 {
            mods |= KeyModifiers::CONTROL;
        }
        mods
    };
    let kind = if button & 64 != 0 {
        if button & 1 != 0 {
            MouseKind::ScrollDown
        } else {
            MouseKind::ScrollUp
        }
    } else {
        let mouse_button = match button & 3 {
            0 => MouseButton::Left,
            1 => MouseButton::Middle,
            _ => MouseButton::Right,
        };
        if !press {
            MouseKind::Up(mouse_button)
        } else if button & 32 != 0 {
            MouseKind::Drag(mouse_button)
        } else {
            MouseKind::Down(mouse_button)
        }
    };
    MouseInput {
        kind,
        column: x.saturating_sub(1),
        row: y.saturating_sub(1),
        modifiers,
    }
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

fn decode_utf8(bytes: &[u8]) -> Option<(char, usize)> {
    if bytes.is_empty() {
        return None;
    }
    let first = bytes[0];
    let len = if first < 0x80 {
        1
    } else if first >> 5 == 0b110 {
        2
    } else if first >> 4 == 0b1110 {
        3
    } else if first >> 3 == 0b11110 {
        4
    } else {
        return Some(('\u{fffd}', 1));
    };
    if bytes.len() < len {
        if bytes[1..].iter().any(|b| b & 0xc0 != 0x80) {
            return Some(('\u{fffd}', 1));
        }
        return None;
    }
    let Ok(text) = std::str::from_utf8(&bytes[..len]) else {
        return Some(('\u{fffd}', 1));
    };
    let ch = text.chars().next()?;
    Some((ch, len))
}

pub fn spawn_input_thread(sender: tokio::sync::mpsc::UnboundedSender<InputEvent>) {
    std::thread::spawn(move || {
        use nix::poll::{PollFd, PollFlags, PollTimeout, poll};
        let mut parser = InputParser::default();
        let mut buffer = [0u8; 4096];
        loop {
            let timeout = if parser.needs_more_input() {
                PollTimeout::from(25u16)
            } else {
                PollTimeout::NONE
            };
            let stdin = io::stdin();
            let mut poll_fds = [PollFd::new(stdin.as_fd(), PollFlags::POLLIN)];
            let ready = match poll(&mut poll_fds, timeout) {
                Ok(count) => count,
                Err(nix::errno::Errno::EINTR) => continue,
                Err(_) => break,
            };
            if ready == 0 {
                for event in parser.flush_escape() {
                    if sender.send(event).is_err() {
                        return;
                    }
                }
                continue;
            }
            match nix::unistd::read(stdin.as_fd(), &mut buffer) {
                Ok(0) => break,
                Ok(size) => {
                    for event in parser.push(&buffer[..size]) {
                        if sender.send(event).is_err() {
                            return;
                        }
                    }
                }
                Err(nix::errno::Errno::EINTR) => continue,
                Err(_) => break,
            }
        }
    });
}

pub struct TerminalModes {
    kitty: bool,
    modify_other: bool,
    mouse: bool,
    pub shift_enter_hint: bool,
}

impl TerminalModes {
    pub fn enable(mouse: bool) -> Self {
        let mut stdout = io::stdout();
        let term = std::env::var("TERM").unwrap_or_default();
        let dumb = term == "dumb" || term == "linux";
        let kitty = !dumb && supports_keyboard_enhancement().unwrap_or(false);
        let modify_other = !dumb && !kitty;
        if kitty {
            let _ = stdout.write_all(b"\x1b[>1u");
        } else if modify_other {
            let _ = stdout.write_all(b"\x1b[>4;2m");
        }
        let _ = stdout.write_all(b"\x1b[?2004h");
        if std::env::var_os("KITTY_WINDOW_ID").is_some() {
            let _ = stdout.write_all(b"\x1b]1337;SetUserVar=accordcode=MQ==\x07");
        }
        if mouse {
            let _ = stdout.write_all(b"\x1b[?1000h\x1b[?1002h\x1b[?1006h");
        }
        let _ = stdout.flush();
        Self {
            kitty,
            modify_other,
            mouse,
            shift_enter_hint: !kitty && !modify_other,
        }
    }
}

impl Drop for TerminalModes {
    fn drop(&mut self) {
        let mut stdout = io::stdout();
        if std::env::var_os("KITTY_WINDOW_ID").is_some() {
            let _ = stdout.write_all(b"\x1b]1337;SetUserVar=accordcode\x07");
        }
        if self.mouse {
            let _ = stdout.write_all(b"\x1b[?1006l\x1b[?1002l\x1b[?1000l");
        }
        let _ = stdout.write_all(b"\x1b[?2004l");
        if self.kitty {
            let _ = stdout.write_all(b"\x1b[<u");
        }
        if self.modify_other {
            let _ = stdout.write_all(b"\x1b[>4;0m");
        }
        let _ = stdout.flush();
    }
}

#[allow(dead_code)]
pub fn sleep_briefly() {
    std::thread::sleep(Duration::from_millis(1));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(events: &[InputEvent]) -> Vec<KeyEvent> {
        events
            .iter()
            .filter_map(|event| match event {
                InputEvent::Key(key) => Some(*key),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn ctrl_c_after_escape_is_not_swallowed() {
        let mut parser = InputParser::default();
        let events = parser.push(b"\x1b\x03");
        let parsed = keys(&events);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].code, KeyCode::Esc);
        assert_eq!(
            parsed[1],
            KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)
        );
    }

    #[test]
    fn invalid_utf8_does_not_block_following_input() {
        let mut parser = InputParser::default();
        let events = parser.push(&[0xc2, b'a']);
        let parsed = keys(&events);
        assert_eq!(parsed[0].code, KeyCode::Char('\u{fffd}'));
        assert_eq!(parsed[1].code, KeyCode::Char('a'));
    }

    #[test]
    fn parses_kitty_shift_enter_and_ctrl_shift_c() {
        let mut parser = InputParser::default();
        let events = parser.push(b"\x1b[13;2u\x1b[99;6u");
        let parsed = keys(&events);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].code, KeyCode::Enter);
        assert!(parsed[0].modifiers.contains(KeyModifiers::SHIFT));
        assert_eq!(parsed[1].code, KeyCode::Char('c'));
        assert!(parsed[1].modifiers.contains(KeyModifiers::CONTROL));
        assert!(parsed[1].modifiers.contains(KeyModifiers::SHIFT));
    }

    #[test]
    fn parses_ctrl_shift_v_from_kitty_and_modify_other_keys() {
        let mut parser = InputParser::default();
        let events = parser.push(b"\x1b[118;6u\x1b[27;6;118~");
        let parsed = keys(&events);
        assert_eq!(parsed.len(), 2);
        for key in parsed {
            assert_eq!(key.code, KeyCode::Char('v'));
            assert!(
                key.modifiers
                    .contains(KeyModifiers::CONTROL | KeyModifiers::SHIFT)
            );
        }
    }

    #[test]
    fn parses_modify_other_keys_shift_enter_split_across_reads() {
        let mut parser = InputParser::default();
        assert!(parser.push(b"\x1b[27;2;").is_empty());
        let events = parser.push(b"13~\r\n");
        let parsed = keys(&events);
        assert_eq!(parsed.len(), 3);
        assert_eq!(parsed[0].code, KeyCode::Enter);
        assert!(parsed[0].modifiers.contains(KeyModifiers::SHIFT));
        assert_eq!(parsed[1], KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert_eq!(parsed[2].code, KeyCode::Char('j'));
        assert!(parsed[2].modifiers.contains(KeyModifiers::CONTROL));
    }

    #[test]
    fn parses_shift_tab_from_csi_z() {
        let mut parser = InputParser::default();
        let events = parser.push(b"\x1b[Z");
        let parsed = keys(&events);
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].code, KeyCode::BackTab);
        assert!(parsed[0].modifiers.contains(KeyModifiers::SHIFT));
    }

    #[test]
    fn parses_split_mouse_click_and_shift_drag() {
        let mut parser = InputParser::default();
        assert!(parser.push(b"\x1b[<0;12;").is_empty());
        let events = parser.push(b"7M\x1b[<36;15;9M\x1b[<4;15;9m");
        assert!(
            matches!(&events[0], InputEvent::Mouse(mouse) if mouse.kind == MouseKind::Down(MouseButton::Left) && (mouse.column, mouse.row) == (11, 6))
        );
        assert!(
            matches!(&events[1], InputEvent::Mouse(mouse) if mouse.kind == MouseKind::Drag(MouseButton::Left) && mouse.modifiers.contains(KeyModifiers::SHIFT))
        );
        assert!(
            matches!(&events[2], InputEvent::Mouse(mouse) if mouse.kind == MouseKind::Up(MouseButton::Left) && mouse.modifiers.contains(KeyModifiers::SHIFT))
        );
    }

    #[test]
    fn interrupted_sequences_cannot_swallow_interrupt() {
        for prefix in [
            b"\x1b[12".as_slice(),
            b"\x1b",
            b"\x1b]",
            b"\x1bO",
            b"\xf0",
            b"\0",
        ] {
            let mut p = InputParser::default();
            p.push(prefix);
            assert!(
                p.push(b"\x03").contains(&InputEvent::Key(KeyEvent::new(
                    KeyCode::Char('c'),
                    KeyModifiers::CONTROL
                ))),
                "{prefix:?}"
            );
        }
    }
    #[test]
    fn paste_preserves_split_escape_after_timeout() {
        let mut p = InputParser::default();
        assert!(p.push(b"\x1b[200~\x1b").is_empty());
        assert!(p.flush_escape().is_empty());
        assert_eq!(p.push(b"[201~"), [InputEvent::Paste(String::new())]);
    }
    #[test]
    fn parses_bracketed_paste_and_sgr_mouse() {
        let mut parser = InputParser::default();
        let events =
            parser.push(b"\x1b[200~hello\r\nworld\x1b[201~\x1b[<0;10;5M\x1b[<0;10;5m\x1b[<64;1;1M");
        assert_eq!(events[0], InputEvent::Paste("hello\r\nworld".to_owned()));
        match &events[1] {
            InputEvent::Mouse(mouse) => {
                assert_eq!(mouse.kind, MouseKind::Down(MouseButton::Left));
                assert_eq!((mouse.column, mouse.row), (9, 4));
            }
            other => panic!("expected mouse, got {other:?}"),
        }
        match &events[2] {
            InputEvent::Mouse(mouse) => assert_eq!(mouse.kind, MouseKind::Up(MouseButton::Left)),
            other => panic!("expected mouse up, got {other:?}"),
        }
        match &events[3] {
            InputEvent::Mouse(mouse) => assert_eq!(mouse.kind, MouseKind::ScrollUp),
            other => panic!("expected wheel, got {other:?}"),
        }
    }

    #[test]
    fn flushes_lone_escape_and_parses_utf8() {
        let mut parser = InputParser::default();
        assert!(parser.push(b"\x1b").is_empty());
        let events = parser.flush_escape();
        assert_eq!(keys(&events)[0].code, KeyCode::Esc);
        let mut parser = InputParser::default();
        let events = parser.push("привет".as_bytes());
        let text: String = keys(&events)
            .iter()
            .filter_map(|key| match key.code {
                KeyCode::Char(ch) => Some(ch),
                _ => None,
            })
            .collect();
        assert_eq!(text, "привет");
    }
}
