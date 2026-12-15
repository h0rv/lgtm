use crossterm::event::KeyCode;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Insert,
    Normal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Editing,
    Save,
    Cancel,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Editor {
    lines: Vec<String>,
    row: usize,
    col: usize,
    pub mode: Mode,
    vim: bool,
    single_line: bool,
    pending: Option<char>,
}

impl Editor {
    #[must_use]
    pub fn new(text: &str, vim: bool, single_line: bool) -> Self {
        let mut lines: Vec<String> = text.split('\n').map(str::to_owned).collect();
        if lines.is_empty() {
            lines.push(String::new());
        }
        let row = lines.len().saturating_sub(1);
        let col = lines.last().map_or(0, |l| l.chars().count());
        Self {
            lines,
            row,
            col,
            mode: Mode::Insert,
            vim,
            single_line,
            pending: None,
        }
    }

    #[must_use]
    pub fn text(&self) -> String {
        self.lines.join("\n")
    }

    #[must_use]
    pub fn lines(&self) -> &[String] {
        &self.lines
    }

    #[must_use]
    pub const fn cursor(&self) -> (usize, usize) {
        (self.row, self.col)
    }

    #[must_use]
    pub const fn vim(&self) -> bool {
        self.vim
    }

    fn line(&self) -> &str {
        self.lines.get(self.row).map_or("", String::as_str)
    }

    fn len(&self) -> usize {
        self.line().chars().count()
    }

    fn byte(&self, col: usize) -> usize {
        self.line()
            .char_indices()
            .nth(col)
            .map_or(self.line().len(), |(i, _)| i)
    }

    pub fn insert_str(&mut self, text: &str) {
        for c in text.chars() {
            if c == '\n' {
                self.newline();
            } else {
                self.insert(c);
            }
        }
    }

    fn insert(&mut self, c: char) {
        let at = self.byte(self.col);
        if let Some(line) = self.lines.get_mut(self.row) {
            line.insert(at, c);
            self.col = self.col.saturating_add(1);
        }
    }

    fn newline(&mut self) {
        let at = self.byte(self.col);
        let Some(line) = self.lines.get_mut(self.row) else {
            return;
        };
        let rest = line.split_off(at);
        self.row = self.row.saturating_add(1);
        self.lines.insert(self.row, rest);
        self.col = 0;
    }

    fn backspace(&mut self) {
        if self.col > 0 {
            self.col = self.col.saturating_sub(1);
            self.delete();
        } else if self.row > 0 {
            let line = self.lines.remove(self.row);
            self.row = self.row.saturating_sub(1);
            self.col = self.len();
            if let Some(prev) = self.lines.get_mut(self.row) {
                prev.push_str(&line);
            }
        }
    }

    fn delete(&mut self) {
        let (from, to) = (self.byte(self.col), self.byte(self.col.saturating_add(1)));
        if let Some(line) = self.lines.get_mut(self.row) {
            line.replace_range(from..to, "");
        }
    }

    fn up(&mut self) {
        self.row = self.row.saturating_sub(1);
        self.col = self.col.min(self.len());
    }

    fn down(&mut self) {
        self.row = self
            .row
            .saturating_add(1)
            .min(self.lines.len().saturating_sub(1));
        self.col = self.col.min(self.len());
    }

    fn word(&mut self, forward: bool) {
        let chars: Vec<char> = self.line().chars().collect();
        let mut at = self.col;
        if forward {
            while chars.get(at).is_some_and(|c| !c.is_whitespace()) {
                at = at.saturating_add(1);
            }
            while chars.get(at).is_some_and(|c| c.is_whitespace()) {
                at = at.saturating_add(1);
            }
        } else {
            while at > 0
                && chars
                    .get(at.saturating_sub(1))
                    .is_some_and(|c| c.is_whitespace())
            {
                at = at.saturating_sub(1);
            }
            while at > 0
                && chars
                    .get(at.saturating_sub(1))
                    .is_some_and(|c| !c.is_whitespace())
            {
                at = at.saturating_sub(1);
            }
        }
        self.col = at.min(chars.len());
    }

    #[expect(
        clippy::wildcard_enum_match_arm,
        reason = "a key table ignores every unbound key; listing all KeyCode variants adds nothing"
    )]
    pub fn key(&mut self, code: KeyCode, ctrl: bool) -> Outcome {
        if ctrl && code == KeyCode::Char('s') {
            return Outcome::Save;
        }
        if self.mode == Mode::Normal {
            return self.normal(code);
        }
        match code {
            KeyCode::Esc if self.vim && !self.single_line => {
                self.mode = Mode::Normal;
                self.col = self.col.min(self.len().saturating_sub(1));
            }
            KeyCode::Esc => return Outcome::Cancel,
            KeyCode::Enter if self.single_line => return Outcome::Save,
            KeyCode::Enter => self.newline(),
            KeyCode::Char('j') if ctrl => self.newline(),
            KeyCode::Char('w') if ctrl => {
                let end = self.col;
                self.word(false);
                for _ in self.col..end {
                    self.delete();
                }
            }
            KeyCode::Char('u') if ctrl => {
                for _ in 0..self.col {
                    self.backspace();
                }
            }
            KeyCode::Char(_) if ctrl => {}
            KeyCode::Char(c) => self.insert(c),
            KeyCode::Backspace => self.backspace(),
            KeyCode::Delete => self.delete(),
            KeyCode::Left => self.col = self.col.saturating_sub(1),
            KeyCode::Right => self.col = self.col.saturating_add(1).min(self.len()),
            KeyCode::Up => self.up(),
            KeyCode::Down => self.down(),
            KeyCode::Home => self.col = 0,
            KeyCode::End => self.col = self.len(),
            _ => {}
        }
        Outcome::Editing
    }

    #[expect(
        clippy::wildcard_enum_match_arm,
        reason = "a key table ignores every unbound key; listing all KeyCode variants adds nothing"
    )]
    fn normal(&mut self, code: KeyCode) -> Outcome {
        let last = self.len().saturating_sub(1);
        if let Some(p) = self.pending.take() {
            match (p, code) {
                ('d', KeyCode::Char('d')) => {
                    if self.lines.len() > 1 {
                        self.lines.remove(self.row);
                        self.row = self.row.min(self.lines.len().saturating_sub(1));
                    } else if let Some(l) = self.lines.get_mut(0) {
                        l.clear();
                    }
                    self.col = 0;
                }
                ('g', KeyCode::Char('g')) => {
                    self.row = 0;
                    self.col = 0;
                }
                _ => {}
            }
            return Outcome::Editing;
        }
        match code {
            KeyCode::Enter => return Outcome::Save,
            KeyCode::Esc | KeyCode::Char('q') => return Outcome::Cancel,
            KeyCode::Char('i') => self.mode = Mode::Insert,
            KeyCode::Char('a') => {
                self.col = self.col.saturating_add(1).min(self.len());
                self.mode = Mode::Insert;
            }
            KeyCode::Char('I') => {
                self.col = 0;
                self.mode = Mode::Insert;
            }
            KeyCode::Char('A') => {
                self.col = self.len();
                self.mode = Mode::Insert;
            }
            KeyCode::Char('o') => {
                self.col = self.len();
                self.newline();
                self.mode = Mode::Insert;
            }
            KeyCode::Char('O') => {
                self.lines.insert(self.row, String::new());
                self.col = 0;
                self.mode = Mode::Insert;
            }
            KeyCode::Char('h') | KeyCode::Left => self.col = self.col.saturating_sub(1),
            KeyCode::Char('l') | KeyCode::Right => self.col = self.col.saturating_add(1).min(last),
            KeyCode::Char('j') | KeyCode::Down => self.down(),
            KeyCode::Char('k') | KeyCode::Up => self.up(),
            KeyCode::Char('w') => self.word(true),
            KeyCode::Char('b') => self.word(false),
            KeyCode::Char('0') => self.col = 0,
            KeyCode::Char('$') => self.col = last,
            KeyCode::Char('G') => {
                self.row = self.lines.len().saturating_sub(1);
                self.col = 0;
            }
            KeyCode::Char('x') => {
                self.delete();
                self.col = self.col.min(self.len().saturating_sub(1));
            }
            KeyCode::Char('D') => {
                let at = self.byte(self.col);
                if let Some(l) = self.lines.get_mut(self.row) {
                    l.truncate(at);
                }
                self.col = self.col.min(self.len().saturating_sub(1));
            }
            KeyCode::Char(c @ ('d' | 'g')) => self.pending = Some(c),
            _ => {}
        }
        Outcome::Editing
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn typed(e: &mut Editor, s: &str) {
        for c in s.chars() {
            let code = if c == '\n' {
                KeyCode::Enter
            } else {
                KeyCode::Char(c)
            };
            e.key(code, false);
        }
    }

    #[test]
    fn vim_keys_should_edit_lines() {
        let mut e = Editor::new("", true, false);
        typed(&mut e, "one\ntwo");
        assert_eq!(e.text(), "one\ntwo");
        e.key(KeyCode::Esc, false);
        assert_eq!(e.mode, Mode::Normal);
        typed(&mut e, "kdd");
        assert_eq!(e.text(), "two");
        typed(&mut e, "A!");
        assert_eq!(e.text(), "two!");
        e.key(KeyCode::Esc, false);
        assert_eq!(e.key(KeyCode::Enter, false), Outcome::Save);
    }

    #[test]
    fn plain_keys_should_join_lines_on_backspace() {
        let mut e = Editor::new("ab\ncd", false, false);
        e.key(KeyCode::Home, false);
        e.key(KeyCode::Backspace, false);
        assert_eq!(e.text(), "abcd");
        assert_eq!(e.cursor(), (0, 2));
        assert_eq!(e.key(KeyCode::Esc, false), Outcome::Cancel);
    }
}
