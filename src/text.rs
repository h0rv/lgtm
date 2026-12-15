use ratatui::style::Style;
use ratatui::text::{Line, Span};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

#[must_use]
pub fn width(s: &str) -> usize {
    UnicodeWidthStr::width(s)
}

#[must_use]
pub fn spans_width(spans: &[Span<'_>]) -> usize {
    spans.iter().map(|s| width(&s.content)).sum()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wrap {
    Words,
    Chars,
}

#[must_use]
pub fn wrap(spans: &[Span<'_>], max: usize, mode: Wrap) -> Vec<Vec<Span<'static>>> {
    let max = max.max(1);
    let mut rows: Vec<Vec<Span<'static>>> = Vec::new();
    let mut row: Vec<Span<'static>> = Vec::new();
    let mut used = 0_usize;
    let tokens = spans.iter().flat_map(|s| tokens(&s.content, s.style, mode));
    for (text, style) in tokens {
        let w = width(&text);
        if used.saturating_add(w) > max && used > 0 {
            rows.push(std::mem::take(&mut row));
            used = 0;
            if mode == Wrap::Words && text.trim().is_empty() {
                continue;
            }
        }
        if w > max {
            for c in text.chars() {
                let cw = c.width().unwrap_or(0);
                if used.saturating_add(cw) > max && used > 0 {
                    rows.push(std::mem::take(&mut row));
                    used = 0;
                }
                push(&mut row, c.to_string(), style);
                used = used.saturating_add(cw);
            }
        } else {
            push(&mut row, text, style);
            used = used.saturating_add(w);
        }
    }
    if !row.is_empty() || rows.is_empty() {
        rows.push(row);
    }
    rows
}

fn tokens(text: &str, style: Style, mode: Wrap) -> Vec<(String, Style)> {
    match mode {
        Wrap::Chars => text.chars().map(|c| (c.to_string(), style)).collect(),
        Wrap::Words => {
            let mut out = Vec::new();
            let mut cur = String::new();
            let mut in_space = false;
            for c in text.chars() {
                let space = c == ' ';
                if space != in_space && !cur.is_empty() {
                    out.push((std::mem::take(&mut cur), style));
                }
                in_space = space;
                cur.push(c);
            }
            if !cur.is_empty() {
                out.push((cur, style));
            }
            out
        }
    }
}

fn push(row: &mut Vec<Span<'static>>, text: String, style: Style) {
    if let Some(last) = row.last_mut()
        && last.style == style
    {
        last.content.to_mut().push_str(&text);
        return;
    }
    row.push(Span::styled(text, style));
}

#[must_use]
pub fn wrap_prefixed(
    spans: &[Span<'_>],
    max: usize,
    first: &[Span<'static>],
    rest: &[Span<'static>],
    mode: Wrap,
) -> Vec<Line<'static>> {
    let room = max.saturating_sub(spans_width(first).max(spans_width(rest)));
    wrap(spans, room, mode)
        .into_iter()
        .enumerate()
        .map(|(i, row)| {
            let mut line = if i == 0 {
                first.to_vec()
            } else {
                rest.to_vec()
            };
            line.extend(row);
            Line::from(line)
        })
        .collect()
}

#[must_use]
pub fn truncate(s: &str, max: usize) -> String {
    if width(s) <= max {
        return s.to_owned();
    }
    let mut out = String::new();
    let mut used = 0_usize;
    for c in s.chars() {
        let cw = c.width().unwrap_or(0);
        if used.saturating_add(cw).saturating_add(1) > max {
            break;
        }
        out.push(c);
        used = used.saturating_add(cw);
    }
    if max > 0 {
        out.push('…');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(rows: &[Vec<Span<'static>>]) -> Vec<String> {
        rows.iter()
            .map(|r| r.iter().map(|s| s.content.as_ref()).collect())
            .collect()
    }

    #[test]
    fn wrap_should_break_at_spaces() {
        let rows = wrap(&[Span::raw("the quick brown fox")], 10, Wrap::Words);
        assert_eq!(texts(&rows), vec!["the quick ", "brown fox"]);
    }

    #[test]
    fn wrap_should_split_words_longer_than_a_row() {
        let rows = wrap(&[Span::raw("abcdefghij kl")], 4, Wrap::Words);
        assert_eq!(texts(&rows), vec!["abcd", "efgh", "ij ", "kl"]);
    }

    #[test]
    fn wrap_should_count_wide_chars_as_two() {
        let rows = wrap(&[Span::raw("日本語")], 4, Wrap::Chars);
        assert_eq!(texts(&rows), vec!["日本", "語"]);
    }

    #[test]
    fn wrap_should_keep_one_empty_row_for_empty_text() {
        assert_eq!(texts(&wrap(&[], 10, Wrap::Words)), vec![""]);
    }

    #[test]
    fn truncate_should_mark_cut_text() {
        assert_eq!(truncate("abcdef", 4), "abc…");
        assert_eq!(truncate("abc", 4), "abc");
    }
}
