use pulldown_cmark::{Event, HeadingLevel, Options, Parser, Tag, TagEnd};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};

use crate::text::{Wrap, spans_width, wrap_prefixed};

#[must_use]
pub fn render(src: &str, width: usize) -> Vec<Line<'static>> {
    render_with(src, width, &|_| None).lines
}

#[derive(Debug, Default)]
pub struct Rendered {
    pub lines: Vec<Line<'static>>,
    pub images: Vec<(usize, usize)>,
}

#[must_use]
pub fn render_with(src: &str, width: usize, rows: &dyn Fn(usize) -> Option<u16>) -> Rendered {
    let opts = Options::ENABLE_TABLES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_GFM;
    let mut md = Md::new(width, rows);
    for event in Parser::new_ext(src, opts) {
        md.event(event);
    }
    md.flush();
    while md.out.last().is_some_and(|l| l.spans.is_empty()) {
        md.out.pop();
    }
    Rendered {
        lines: md.out,
        images: md.images,
    }
}

struct ListLevel {
    next: Option<u64>,
    indent: usize,
}

struct Md<'r> {
    width: usize,
    rows: &'r dyn Fn(usize) -> Option<u16>,
    image_count: usize,
    images: Vec<(usize, usize)>,
    hide_alt: bool,
    out: Vec<Line<'static>>,
    cur: Vec<Span<'static>>,
    styles: Vec<Style>,
    quote: usize,
    lists: Vec<ListLevel>,
    bullet: Option<String>,
    code: Option<String>,
}

fn dim() -> Style {
    Style::new().add_modifier(Modifier::DIM)
}

impl<'r> Md<'r> {
    fn new(width: usize, rows: &'r dyn Fn(usize) -> Option<u16>) -> Self {
        Self {
            width,
            rows,
            image_count: 0,
            images: Vec::new(),
            hide_alt: false,
            out: Vec::new(),
            cur: Vec::new(),
            styles: Vec::new(),
            quote: 0,
            lists: Vec::new(),
            bullet: None,
            code: None,
        }
    }

    fn style(&self) -> Style {
        self.styles
            .iter()
            .fold(Style::new(), |acc, s| acc.patch(*s))
    }

    fn image(&mut self) -> bool {
        let index = self.image_count;
        self.image_count = self.image_count.saturating_add(1);
        let Some(rows) = (self.rows)(index) else {
            return false;
        };
        self.flush();
        self.images.push((self.out.len(), index));
        for _ in 0..rows {
            self.out.push(Line::default());
        }
        true
    }

    fn text(&mut self, text: &str) {
        if self.hide_alt {
            return;
        }
        let style = self.style();
        self.cur.push(Span::styled(text.to_owned(), style));
    }

    fn prefixes(&mut self) -> (Vec<Span<'static>>, Vec<Span<'static>>) {
        let mut base = Vec::new();
        for _ in 0..self.quote {
            base.push(Span::styled("│ ", dim()));
        }
        let outer: usize = self.lists.iter().rev().skip(1).map(|l| l.indent).sum();
        let own = self.lists.last().map_or(0, |l| l.indent);
        let mut first = base.clone();
        let mut rest = base;
        match self.bullet.take() {
            Some(b) => {
                first.push(Span::raw(" ".repeat(outer)));
                first.push(Span::styled(b, Style::new().fg(Color::Cyan)));
            }
            None => first.push(Span::raw(" ".repeat(outer.saturating_add(own)))),
        }
        rest.push(Span::raw(" ".repeat(outer.saturating_add(own))));
        (first, rest)
    }

    fn flush(&mut self) {
        if self.cur.is_empty() && self.bullet.is_none() {
            return;
        }
        let spans = std::mem::take(&mut self.cur);
        let (first, rest) = self.prefixes();
        self.out.extend(wrap_prefixed(
            &spans,
            self.width,
            &first,
            &rest,
            Wrap::Words,
        ));
    }

    fn blank(&mut self) {
        if self.out.last().is_some_and(|l| !l.spans.is_empty()) {
            let (_, rest) = self.prefixes();
            let quoted: Vec<Span<'static>> = rest
                .into_iter()
                .filter(|s| !s.content.trim().is_empty())
                .collect();
            self.out.push(Line::from(quoted));
        }
    }

    fn code_block(&mut self, code: &str) {
        let (_, rest) = self.prefixes();
        let gutter = Span::styled("▏ ", dim());
        let mut prefix = rest;
        prefix.push(gutter);
        let room = self.width.saturating_sub(spans_width(&prefix));
        for line in code.trim_end_matches('\n').split('\n') {
            let shown = crate::text::truncate(line, room);
            let mut spans = prefix.clone();
            spans.push(Span::styled(shown, Style::new().fg(Color::Yellow)));
            self.out.push(Line::from(spans));
        }
    }

    fn html(&mut self, html: &str) {
        let mut rest = html;
        while let Some(start) = rest.find('<') {
            self.html_text(rest.get(..start).unwrap_or_default());
            let after = rest.get(start..).unwrap_or_default();
            if after.starts_with("<!--") {
                rest = after
                    .find("-->")
                    .and_then(|e| after.get(e.saturating_add(3)..))
                    .unwrap_or_default();
                continue;
            }
            let end = after.find('>').map_or(after.len(), |e| e.saturating_add(1));
            let tag = after.get(..end).unwrap_or_default().to_ascii_lowercase();
            if tag.starts_with("<img") {
                if !self.image() {
                    self.cur.push(Span::styled("[image]", dim()));
                }
            } else if tag.starts_with("<br")
                || tag.starts_with("</p")
                || tag.starts_with("</summary")
            {
                self.flush();
            } else if tag.starts_with("<summary") {
                self.cur.push(Span::styled("▸ ", dim()));
            }
            rest = after.get(end..).unwrap_or_default();
        }
        self.html_text(rest);
    }

    fn html_text(&mut self, text: &str) {
        let text = text.replace('\n', " ");
        if !text.trim().is_empty() {
            self.text(text.trim());
            self.text(" ");
        }
    }

    fn event(&mut self, event: Event<'_>) {
        if let Some(code) = &mut self.code {
            match event {
                Event::Text(t) => code.push_str(&t),
                Event::End(TagEnd::CodeBlock) => {
                    let code = self.code.take().unwrap_or_default();
                    self.code_block(&code);
                    self.blank();
                }
                Event::Start(_)
                | Event::End(_)
                | Event::Code(_)
                | Event::InlineMath(_)
                | Event::DisplayMath(_)
                | Event::Html(_)
                | Event::InlineHtml(_)
                | Event::FootnoteReference(_)
                | Event::SoftBreak
                | Event::HardBreak
                | Event::Rule
                | Event::TaskListMarker(_) => {}
            }
            return;
        }
        if let Some(event) = self.block(event) {
            self.inline(event);
        }
    }

    #[expect(
        clippy::wildcard_enum_match_arm,
        reason = "block tags are split from inline ones; the rest fall through to inline"
    )]
    fn block<'e>(&mut self, event: Event<'e>) -> Option<Event<'e>> {
        match event {
            Event::Start(Tag::Heading { level, .. }) => {
                self.flush();
                let style = match level {
                    HeadingLevel::H1 | HeadingLevel::H2 => {
                        Style::new().fg(Color::Magenta).add_modifier(Modifier::BOLD)
                    }
                    HeadingLevel::H3 | HeadingLevel::H4 | HeadingLevel::H5 | HeadingLevel::H6 => {
                        Style::new().add_modifier(Modifier::BOLD)
                    }
                };
                self.styles.push(style);
            }
            Event::End(TagEnd::Heading(_)) => {
                self.styles.pop();
                self.flush();
                self.blank();
            }
            Event::End(TagEnd::Paragraph) => {
                self.flush();
                self.blank();
            }
            Event::Start(Tag::BlockQuote(_)) => {
                self.flush();
                self.quote = self.quote.saturating_add(1);
            }
            Event::End(TagEnd::BlockQuote(_)) => {
                self.flush();
                let bare =
                    |l: &Line<'_>| l.spans.iter().all(|s| matches!(s.content.trim(), "" | "│"));
                if self.out.last().is_some_and(bare) {
                    self.out.pop();
                }
                self.quote = self.quote.saturating_sub(1);
                self.blank();
            }
            Event::Start(Tag::CodeBlock(_)) => {
                self.flush();
                self.code = Some(String::new());
            }
            Event::Start(Tag::List(start)) => {
                self.flush();
                let indent = start.map_or(2, |n| n.to_string().len().saturating_add(2));
                self.lists.push(ListLevel {
                    next: start,
                    indent,
                });
            }
            Event::End(TagEnd::List(_)) => {
                self.flush();
                self.lists.pop();
                if self.lists.is_empty() {
                    self.blank();
                }
            }
            Event::Start(Tag::Item) => {
                self.flush();
                let bullet = match self.lists.last_mut() {
                    Some(ListLevel {
                        next: Some(n),
                        indent,
                    }) => {
                        let b = format!("{n}.");
                        *n = n.saturating_add(1);
                        format!("{b:<w$}", w = *indent)
                    }
                    Some(ListLevel { next: None, .. }) | None => "• ".to_owned(),
                };
                self.bullet = Some(bullet);
            }
            Event::End(TagEnd::Item | TagEnd::TableHead | TagEnd::TableRow | TagEnd::HtmlBlock)
            | Event::HardBreak => self.flush(),
            Event::End(TagEnd::TableCell) => self.cur.push(Span::styled(" │ ", dim())),
            Event::End(TagEnd::Table) => self.blank(),
            Event::Rule => {
                self.flush();
                self.out.push(Line::from(Span::styled(
                    "─".repeat(self.width.min(40)),
                    dim(),
                )));
                self.blank();
            }
            other => return Some(other),
        }
        None
    }

    #[expect(
        clippy::wildcard_enum_match_arm,
        reason = "most Markdown tags carry no styling in a terminal; listing each adds nothing"
    )]
    fn inline(&mut self, event: Event<'_>) {
        match event {
            Event::TaskListMarker(done) => {
                let (mark, style) = if done {
                    ("✓ ", Style::new().fg(Color::Green))
                } else {
                    ("☐ ", dim())
                };
                self.cur.push(Span::styled(mark, style));
            }
            Event::Start(Tag::Emphasis) => {
                self.styles
                    .push(Style::new().add_modifier(Modifier::ITALIC));
            }
            Event::Start(Tag::Strong) => {
                self.styles.push(Style::new().add_modifier(Modifier::BOLD));
            }
            Event::Start(Tag::Strikethrough) => {
                self.styles
                    .push(Style::new().add_modifier(Modifier::CROSSED_OUT));
            }
            Event::Start(Tag::Link { .. }) => self.styles.push(
                Style::new()
                    .fg(Color::Blue)
                    .add_modifier(Modifier::UNDERLINED),
            ),
            Event::Start(Tag::Image { .. }) => {
                if self.image() {
                    self.hide_alt = true;
                } else {
                    self.cur.push(Span::styled("[image: ", dim()));
                    self.styles.push(dim());
                }
            }
            Event::End(TagEnd::Image) => {
                if self.hide_alt {
                    self.hide_alt = false;
                } else {
                    self.styles.pop();
                    self.cur.push(Span::styled("]", dim()));
                }
            }
            Event::End(
                TagEnd::Emphasis | TagEnd::Strong | TagEnd::Strikethrough | TagEnd::Link,
            ) => {
                self.styles.pop();
            }
            Event::Html(h) | Event::InlineHtml(h) => self.html(&h),
            Event::Text(t) => self.text(&t),
            Event::Code(t) => self
                .cur
                .push(Span::styled(t.into_string(), Style::new().fg(Color::Cyan))),
            Event::SoftBreak => self.text(" "),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain(lines: &[Line<'_>]) -> Vec<String> {
        lines
            .iter()
            .map(|l| {
                l.spans
                    .iter()
                    .map(|s| s.content.as_ref())
                    .collect::<String>()
            })
            .collect()
    }

    #[test]
    fn render_should_lay_out_blocks() {
        let src = "# Title\n\nSome *text* here.\n\n- one\n- two\n  1. nested\n\n> quoted\n\n```rust\nfn x() {}\n```\n";
        assert_eq!(
            plain(&render(src, 40)),
            vec![
                "Title",
                "",
                "Some text here.",
                "",
                "• one",
                "• two",
                "  1. nested",
                "",
                "│ quoted",
                "",
                "▏ fn x() {}",
            ]
        );
    }

    #[test]
    fn render_should_wrap_list_items_under_their_text() {
        let lines = render("- alpha beta gamma", 10);
        assert_eq!(plain(&lines), vec!["• alpha ", "  beta ", "  gamma"]);
    }

    #[test]
    fn render_should_strip_html_and_comments() {
        let src = "<!-- hidden -->\n<details><summary>More</summary>\n\nBody\n\n</details>\n<img src=\"x.png\">";
        let text = plain(&render(src, 40)).join("|");
        assert!(!text.contains("hidden"), "{text}");
        assert!(
            text.contains("More") && text.contains("Body") && text.contains("[image]"),
            "{text}"
        );
    }

    #[test]
    fn render_with_should_reserve_rows_for_loaded_images_only() {
        let src = "Before ![one](a.png) after\n\n<img src=\"b.png\">\n\n![three](c.png)";
        let out = render_with(src, 40, &|i| (i != 1).then_some(2));
        assert_eq!(out.images, vec![(1, 0), (6, 2)]);
        let text = plain(&out.lines);
        assert_eq!(text.first().map(String::as_str), Some("Before "));
        assert_eq!(text.get(3).map(String::as_str), Some(" after"));
        assert!(text.iter().any(|l| l.contains("[image]")), "{text:?}");
    }
}
