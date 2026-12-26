use ratatui::text::Span;

pub fn tail(text: &str, width: usize) -> String {
    if width == 0 {
        return String::new();
    }
    if Span::raw(text).width() <= width {
        return text.to_owned();
    }
    let mut remaining = width - 1;
    let mut start = text.len();
    for g in crate::tui_input::graphemes(text).into_iter().rev() {
        let w = Span::raw(g).width();
        if w > remaining {
            break;
        }
        remaining -= w;
        start -= g.len();
    }
    format!("…{}", &text[start..])
}

pub fn truncate_display_width(text: &str, max_width: usize) -> String {
    if max_width == 0 {
        return String::new();
    }
    if Span::raw(text).width() <= max_width {
        return text.to_owned();
    }
    if max_width == 1 {
        return "…".to_owned();
    }
    let budget = max_width - 1;
    let mut result = String::new();
    let mut used = 0;
    for g in Span::raw(text).styled_graphemes(ratatui::style::Style::default()) {
        used += Span::raw(g.symbol).width();
        if used > budget {
            break;
        }
        result.push_str(g.symbol);
    }
    result.push('…');
    result
}

pub fn responsive_hint_items<'a>(
    width: u16,
    items: &'a [(&'a str, &'a str)],
) -> Vec<(&'a str, &'a str)> {
    let keep = if width < 40 {
        1
    } else if width < 52 {
        2
    } else {
        items.len()
    };
    items.iter().copied().take(keep).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncates_by_display_width_without_splitting_utf8() {
        assert_eq!(truncate_display_width("Привет 👋", 4), "При…");
        assert_eq!(truncate_display_width("abc", 2), "a…");
        assert_eq!(truncate_display_width("abc", 0), "");
    }

    #[test]
    fn keeps_short_text_and_handles_long_paths() {
        assert_eq!(truncate_display_width("模型 🚀", 8), "模型 🚀");
        assert_eq!(
            truncate_display_width("/very/long/project/path", 10),
            "/very/lon…"
        );
    }

    #[test]
    fn responsive_hints_drop_low_priority_items_at_narrow_widths() {
        let items = [("Enter", "send"), ("Esc", "stop"), ("↑↓", "scroll")];
        assert_eq!(responsive_hint_items(32, &items), vec![items[0]]);
        assert_eq!(responsive_hint_items(60, &items), items.to_vec());
    }
}
