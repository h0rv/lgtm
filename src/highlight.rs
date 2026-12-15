use std::sync::OnceLock;

use ratatui::style::{Color, Modifier, Style};
use ratatui::text::Span;
use syntect::easy::HighlightLines;
use syntect::highlighting::{FontStyle, Theme};
use syntect::parsing::{SyntaxReference, SyntaxSet};

#[derive(Debug)]
pub struct Highlighter {
    syntaxes: SyntaxSet,
    theme: Theme,
}

// Loading the bundled syntaxes takes tens of milliseconds, so only workers call this.
pub fn get() -> &'static Highlighter {
    static CELL: OnceLock<Highlighter> = OnceLock::new();
    CELL.get_or_init(|| Highlighter {
        syntaxes: two_face::syntax::extra_newlines(),
        theme: two_face::theme::extra()
            .get(two_face::theme::EmbeddedThemeName::Ansi)
            .clone(),
    })
}

impl Highlighter {
    #[must_use]
    pub fn syntax(&self, path: &str, lang: Option<&str>) -> &SyntaxReference {
        let by_lang = lang.and_then(|l| self.syntaxes.find_syntax_by_token(l));
        let file = path.rsplit('/').next().unwrap_or(path);
        let by_ext = || {
            file.rsplit_once('.')
                .and_then(|(_, ext)| self.syntaxes.find_syntax_by_extension(ext))
                .or_else(|| self.syntaxes.find_syntax_by_extension(file))
        };
        by_lang
            .or_else(by_ext)
            .unwrap_or_else(|| self.syntaxes.find_syntax_plain_text())
    }

    #[must_use]
    pub fn extension_for(&self, lang: &str) -> Option<String> {
        self.syntaxes
            .find_syntax_by_token(lang)
            .and_then(|s| s.file_extensions.first().cloned())
    }

    #[must_use]
    pub fn stream<'a>(&'a self, syntax: &'a SyntaxReference) -> Stream<'a> {
        Stream {
            hl: HighlightLines::new(syntax, &self.theme),
            syntaxes: &self.syntaxes,
        }
    }
}

pub struct Stream<'a> {
    hl: HighlightLines<'a>,
    syntaxes: &'a SyntaxSet,
}

impl Stream<'_> {
    pub fn line(&mut self, text: &str) -> Vec<Span<'static>> {
        let with_nl = format!("{text}\n");
        match self.hl.highlight_line(&with_nl, self.syntaxes) {
            Ok(pieces) => pieces
                .into_iter()
                .filter_map(|(style, piece)| {
                    let piece = piece.trim_end_matches('\n');
                    (!piece.is_empty()).then(|| Span::styled(piece.to_owned(), convert(style)))
                })
                .collect(),
            Err(_) => vec![Span::raw(text.to_owned())],
        }
    }
}

// bat's "ansi" theme stores a palette index in red with alpha 0, and "default" as alpha 1.
fn convert(style: syntect::highlighting::Style) -> Style {
    let fg = style.foreground;
    let mut out = Style::new();
    if fg.a == 0 {
        out = out.fg(ansi(fg.r));
    }
    if style.font_style.contains(FontStyle::BOLD) {
        out = out.add_modifier(Modifier::BOLD);
    }
    if style.font_style.contains(FontStyle::ITALIC) {
        out = out.add_modifier(Modifier::ITALIC);
    }
    if style.font_style.contains(FontStyle::UNDERLINE) {
        out = out.add_modifier(Modifier::UNDERLINED);
    }
    out
}

fn ansi(index: u8) -> Color {
    match index {
        0 => Color::Black,
        1 => Color::Red,
        2 => Color::Green,
        3 => Color::Yellow,
        4 => Color::Blue,
        5 => Color::Magenta,
        6 => Color::Cyan,
        7 => Color::Gray,
        8 => Color::DarkGray,
        9 => Color::LightRed,
        10 => Color::LightGreen,
        11 => Color::LightYellow,
        12 => Color::LightBlue,
        13 => Color::LightMagenta,
        14 => Color::LightCyan,
        15 => Color::White,
        _ => Color::Reset,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn highlighter_should_pick_syntax_by_extension_and_override() {
        let h = get();
        assert_eq!(h.syntax("src/main.rs", None).name, "Rust");
        assert_eq!(h.syntax("Makefile.tpl", Some("go")).name, "Go");
        assert_eq!(h.syntax("README", None).name, "Plain Text");
    }

    #[test]
    fn stream_should_color_keywords_with_ansi_colors() {
        let h = get();
        let mut s = h.stream(h.syntax("x.rs", None));
        let spans = s.line("fn main() {}");
        let text: String = spans.iter().map(|s| s.content.as_ref()).collect();
        assert_eq!(text, "fn main() {}");
        assert!(spans.iter().any(|s| s.style.fg.is_some()), "{spans:?}");
    }
}
