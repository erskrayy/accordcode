use ratatui::{
    crossterm::event::{KeyCode, KeyEvent, KeyModifiers},
    text::Span,
};

pub const INPUT_LIMIT: usize = 32 * 1024;

pub struct VisualLayout {
    pub lines: Vec<String>,
    pub cursor_row: usize,
    pub cursor_col: usize,
}

#[derive(Default)]
pub struct Editor {
    text: String,
    cursor: usize,
}

impl Editor {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    pub fn clear(&mut self) {
        self.text.clear();
        self.cursor = 0;
    }

    pub fn set(&mut self, text: String) {
        self.text = text;
        truncate_to_limit(&mut self.text, INPUT_LIMIT);
        self.cursor = self.text.len();
    }

    pub fn take(&mut self) -> String {
        self.cursor = 0;
        std::mem::take(&mut self.text)
    }

    /// Inserts text at the cursor, normalizing line endings and dropping other controls.
    /// Returns true when at least one character was inserted.
    pub fn insert_str(&mut self, text: &str, limit: usize) -> bool {
        let mut accepted = String::new();
        let mut chars = text.chars().peekable();
        while let Some(mut ch) = chars.next() {
            if ch == '\r' {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                ch = '\n';
            }
            if ch.is_control() && ch != '\n' {
                continue;
            }
            if self.text.len() + accepted.len() + ch.len_utf8() > limit {
                break;
            }
            accepted.push(ch);
        }
        if accepted.is_empty() {
            return false;
        }
        self.text.insert_str(self.cursor, &accepted);
        self.cursor += accepted.len();
        true
    }

    pub fn insert_char(&mut self, ch: char, limit: usize) -> bool {
        if ch.is_control() || self.text.len() + ch.len_utf8() > limit {
            return false;
        }
        self.text.insert(self.cursor, ch);
        self.cursor += ch.len_utf8();
        true
    }

    fn insert_newline(&mut self, limit: usize) -> bool {
        if self.text.len() >= limit {
            return false;
        }
        self.text.insert(self.cursor, '\n');
        self.cursor += 1;
        true
    }

    fn prev_boundary(&self) -> Option<usize> {
        self.text[..self.cursor]
            .char_indices()
            .next_back()
            .map(|(index, _)| index)
    }

    fn next_boundary(&self) -> Option<usize> {
        let ch = self.text[self.cursor..].chars().next()?;
        Some(self.cursor + ch.len_utf8())
    }

    fn move_left(&mut self) -> bool {
        match self.prev_boundary() {
            Some(index) => {
                self.cursor = index;
                true
            }
            None => false,
        }
    }

    fn move_right(&mut self) -> bool {
        match self.next_boundary() {
            Some(index) => {
                self.cursor = index;
                true
            }
            None => false,
        }
    }

    fn move_home(&mut self) -> bool {
        let start = self.line_start();
        if self.cursor == start {
            return false;
        }
        self.cursor = start;
        true
    }

    fn move_end(&mut self) -> bool {
        let end = self.line_end();
        if self.cursor == end {
            return false;
        }
        self.cursor = end;
        true
    }

    fn move_word_left(&mut self) -> bool {
        let target = self.word_left_index();
        if target == self.cursor {
            return false;
        }
        self.cursor = target;
        true
    }

    fn move_word_right(&mut self) -> bool {
        let target = self.word_right_index();
        if target == self.cursor {
            return false;
        }
        self.cursor = target;
        true
    }

    fn word_left_index(&self) -> usize {
        let mut index = self.cursor;
        while let Some((prev, ch)) = self.text[..index].char_indices().next_back() {
            if ch.is_whitespace() {
                index = prev;
            } else {
                break;
            }
        }
        while let Some((prev, ch)) = self.text[..index].char_indices().next_back() {
            if !ch.is_whitespace() {
                index = prev;
            } else {
                break;
            }
        }
        index
    }

    fn word_right_index(&self) -> usize {
        let mut index = self.cursor;
        while let Some(ch) = self.text[index..].chars().next() {
            if ch.is_whitespace() {
                index += ch.len_utf8();
            } else {
                break;
            }
        }
        while let Some(ch) = self.text[index..].chars().next() {
            if !ch.is_whitespace() {
                index += ch.len_utf8();
            } else {
                break;
            }
        }
        index
    }

    fn backspace(&mut self) -> bool {
        let Some(prev) = self.prev_boundary() else {
            return false;
        };
        self.text.replace_range(prev..self.cursor, "");
        self.cursor = prev;
        true
    }

    fn delete(&mut self) -> bool {
        let Some(next) = self.next_boundary() else {
            return false;
        };
        self.text.replace_range(self.cursor..next, "");
        true
    }

    fn delete_word_backward(&mut self) -> bool {
        let target = self.word_left_index();
        if target == self.cursor {
            return false;
        }
        self.text.replace_range(target..self.cursor, "");
        self.cursor = target;
        true
    }

    fn delete_word_forward(&mut self) -> bool {
        let target = self.word_right_index();
        if target == self.cursor {
            return false;
        }
        self.text.replace_range(self.cursor..target, "");
        true
    }

    fn delete_to_line_start(&mut self) -> bool {
        let start = self.line_start();
        if start == self.cursor {
            return false;
        }
        self.text.replace_range(start..self.cursor, "");
        self.cursor = start;
        true
    }

    fn delete_to_line_end(&mut self) -> bool {
        let end = self.line_end();
        if end == self.cursor {
            return false;
        }
        self.text.replace_range(self.cursor..end, "");
        true
    }

    fn line_start(&self) -> usize {
        self.text[..self.cursor]
            .rfind('\n')
            .map_or(0, |index| index + 1)
    }

    fn line_end(&self) -> usize {
        self.text[self.cursor..]
            .find('\n')
            .map_or(self.text.len(), |index| self.cursor + index)
    }

    fn move_line(&mut self, up: bool) -> bool {
        let start = self.line_start();
        let column = self.text[start..self.cursor].chars().count();
        if up {
            if start == 0 {
                return false;
            }
            let prev_end = start - 1;
            let prev_start = self.text[..prev_end]
                .rfind('\n')
                .map_or(0, |index| index + 1);
            self.cursor = prev_start + nth_char_boundary(&self.text[prev_start..prev_end], column);
            true
        } else {
            let end = self.line_end();
            if end == self.text.len() {
                return false;
            }
            let next_start = end + 1;
            let next_end = self.text[next_start..]
                .find('\n')
                .map_or(self.text.len(), |index| next_start + index);
            self.cursor = next_start + nth_char_boundary(&self.text[next_start..next_end], column);
            true
        }
    }

    pub fn move_up_line(&mut self) -> bool {
        self.move_line(true)
    }

    pub fn move_down_line(&mut self) -> bool {
        self.move_line(false)
    }

    pub fn apply_key(&mut self, key: KeyEvent, limit: usize) -> bool {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        match key.code {
            KeyCode::Left if ctrl => self.move_word_left(),
            KeyCode::Left if !alt => self.move_left(),
            KeyCode::Right if ctrl => self.move_word_right(),
            KeyCode::Right if !alt => self.move_right(),
            KeyCode::Home => self.move_home(),
            KeyCode::End => self.move_end(),
            KeyCode::Backspace if ctrl || alt => self.delete_word_backward(),
            KeyCode::Backspace => self.backspace(),
            KeyCode::Delete if ctrl || alt => self.delete_word_forward(),
            KeyCode::Delete => self.delete(),
            KeyCode::Char('a') if ctrl => self.move_home(),
            KeyCode::Char('e') if ctrl => self.move_end(),
            KeyCode::Char('u') if ctrl => self.delete_to_line_start(),
            KeyCode::Char('k') if ctrl => self.delete_to_line_end(),
            KeyCode::Char('w') if ctrl => self.delete_word_backward(),
            KeyCode::Char(ch) if !ctrl && !alt && !ch.is_control() => self.insert_char(ch, limit),
            _ => false,
        }
    }

    pub fn newline(&mut self, limit: usize) -> bool {
        self.insert_newline(limit)
    }

    pub fn visual_lines(&self, width: usize) -> VisualLayout {
        let width = width.max(1);
        let mut lines = vec![String::new()];
        let mut column = 0usize;
        let mut cursor = None;
        for (index, ch) in self.text.char_indices() {
            if index == self.cursor && cursor.is_none() {
                if column >= width
                    && let Some(next) = self.text[index..].chars().next()
                    && next != '\n'
                {
                    lines.push(String::new());
                    column = 0;
                }
                cursor = Some((lines.len() - 1, column));
            }
            if ch == '\n' {
                lines.push(String::new());
                column = 0;
                continue;
            }
            let char_width = char_width(ch);
            if column > 0 && column + char_width > width {
                lines.push(String::new());
                column = 0;
            }
            if let Some(line) = lines.last_mut() {
                line.push(ch);
            }
            column += char_width;
        }
        let (cursor_row, cursor_col) = cursor.unwrap_or((lines.len().saturating_sub(1), column));
        VisualLayout {
            lines,
            cursor_row,
            cursor_col,
        }
    }
}

fn truncate_to_limit(text: &mut String, limit: usize) {
    if text.len() <= limit {
        return;
    }
    let mut end = 0;
    for (index, ch) in text.char_indices() {
        if index + ch.len_utf8() > limit {
            break;
        }
        end = index + ch.len_utf8();
    }
    text.truncate(end);
}

fn nth_char_boundary(text: &str, count: usize) -> usize {
    text.char_indices()
        .nth(count)
        .map_or(text.len(), |(index, _)| index)
}

fn char_width(ch: char) -> usize {
    Span::raw(ch.to_string()).width()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
        KeyEvent::new(code, modifiers)
    }

    #[test]
    fn edit_and_move_cursor_at_char_boundaries() {
        let mut editor = Editor::new();
        editor.insert_str("привет", INPUT_LIMIT);
        editor.insert_str(" мир", INPUT_LIMIT);
        assert!(editor.apply_key(key(KeyCode::Left, KeyModifiers::empty()), INPUT_LIMIT));
        assert!(editor.insert_char('!', INPUT_LIMIT));
        assert_eq!(editor.text(), "привет ми!р");
        assert!(editor.apply_key(key(KeyCode::Backspace, KeyModifiers::empty()), INPUT_LIMIT));
        assert_eq!(editor.text(), "привет мир");
    }

    #[test]
    fn word_and_line_shortcuts() {
        let mut editor = Editor::new();
        editor.insert_str("one two\nthree", INPUT_LIMIT);
        assert!(editor.apply_key(key(KeyCode::Char('w'), KeyModifiers::CONTROL), INPUT_LIMIT));
        assert_eq!(editor.text(), "one two\n");
        assert!(editor.move_up_line());
        assert!(editor.insert_str("zero ", INPUT_LIMIT));
        assert_eq!(editor.text(), "zero one two\n");
        assert!(editor.apply_key(key(KeyCode::End, KeyModifiers::empty()), INPUT_LIMIT));
        assert!(editor.insert_char('!', INPUT_LIMIT));
        assert_eq!(editor.text(), "zero one two!\n");
    }

    #[test]
    fn visual_layout_wraps_and_tracks_cursor() {
        let mut editor = Editor::new();
        editor.insert_str("abcdef", INPUT_LIMIT);
        editor.apply_key(key(KeyCode::Home, KeyModifiers::empty()), INPUT_LIMIT);
        editor.apply_key(key(KeyCode::Right, KeyModifiers::empty()), INPUT_LIMIT);
        let layout = editor.visual_lines(4);
        assert_eq!(layout.lines, vec!["abcd", "ef"]);
        assert_eq!((layout.cursor_row, layout.cursor_col), (0, 1));
        editor.set("abcd".to_owned());
        let layout = editor.visual_lines(4);
        assert_eq!(layout.lines, vec!["abcd"]);
        assert_eq!((layout.cursor_row, layout.cursor_col), (0, 4));
        editor.set("a\nb".to_owned());
        let layout = editor.visual_lines(4);
        assert_eq!(layout.lines, vec!["a", "b"]);
        assert_eq!((layout.cursor_row, layout.cursor_col), (1, 1));
    }

    #[test]
    fn paste_preserves_cr_and_crlf_line_breaks_with_byte_limit() {
        let mut editor = Editor::new();
        assert!(editor.insert_str("я\r\nб\rв", 6));
        assert_eq!(editor.text(), "я\nб\n");
        assert_eq!(editor.cursor, 6);
        assert!(!editor.insert_str("г", 6));
    }

    #[test]
    fn paste_filters_controls_and_respects_limit() {
        let mut editor = Editor::new();
        assert!(editor.insert_str("ab\tc\n", 5));
        assert_eq!(editor.text(), "abc\n");
        assert_eq!(editor.text().len(), 4);
        assert!(editor.insert_char('d', 5));
        assert!(!editor.insert_char('e', 5));
        assert!(!editor.insert_str("more", 5));
        assert_eq!(editor.text(), "abc\nd");
    }
}
