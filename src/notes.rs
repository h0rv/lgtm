use std::fmt::Write as _;

use serde::Serialize;

use crate::domain::{ChangeRequest, CrDetail, DraftKind, ReviewDraft, Side};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Notes {
    pub pr: String,
    pub url: String,
    pub title: String,
    pub base: String,
    pub head: String,
    pub head_sha: String,
    pub items: Vec<Item>,
    pub open_threads: Vec<Thread>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Item {
    pub kind: DraftKind,
    pub path: String,
    pub side: Side,
    pub start_line: Option<u32>,
    pub line: u32,
    pub code: Vec<String>,
    pub body: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Thread {
    pub path: String,
    pub line: Option<u32>,
    pub comments: Vec<ThreadComment>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ThreadComment {
    pub author: String,
    pub body: String,
}

impl Notes {
    #[must_use]
    pub fn new(cr: &ChangeRequest, draft: Option<&ReviewDraft>, detail: Option<&CrDetail>) -> Self {
        let items = draft.map_or_else(Default::default, |d| {
            d.comments
                .iter()
                .map(|c| Item {
                    kind: c.kind,
                    path: c.path.to_string(),
                    side: c.side,
                    start_line: c.start.map(|(_, l)| l),
                    line: c.line,
                    code: c.code.clone(),
                    body: c.body.clone(),
                })
                .collect()
        });
        let open_threads = detail.map_or_else(Default::default, |d| {
            d.threads
                .iter()
                .filter(|t| !t.resolved)
                .map(|t| Thread {
                    path: t.path.to_string(),
                    line: t.line,
                    comments: t
                        .comments
                        .iter()
                        .map(|c| ThreadComment {
                            author: c.author.as_ref().map_or("ghost", |a| a.as_str()).to_owned(),
                            body: c.body.clone(),
                        })
                        .collect(),
                })
                .collect()
        });
        Self {
            pr: cr.key.to_string(),
            url: cr.url.as_str().to_owned(),
            title: cr.title.as_str().to_owned(),
            base: cr.base_ref.to_string(),
            head: cr.head_ref.to_string(),
            head_sha: cr.head_sha.as_str().to_owned(),
            items,
            open_threads,
        }
    }

    #[must_use]
    pub fn file_stem(&self) -> String {
        self.pr
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '.' {
                    c
                } else {
                    '-'
                }
            })
            .collect()
    }

    #[must_use]
    pub fn markdown(&self) -> String {
        let mut out = String::new();
        let _ = writeln!(out, "# Review notes: {}\n", self.pr);
        let _ = writeln!(out, "{}\n", self.title);
        let _ = writeln!(out, "- URL: {}", self.url);
        let _ = writeln!(
            out,
            "- Branch: `{}` into `{}` at `{}`\n",
            self.head, self.base, self.head_sha
        );
        if !self.items.is_empty() {
            out.push_str("## Comments and notes\n");
        }
        for item in &self.items {
            let kind = match item.kind {
                DraftKind::Comment => "comment",
                DraftKind::Note => "note",
            };
            let side = match item.side {
                Side::Old => "old",
                Side::New => "new",
            };
            let lines = item
                .start_line
                .map_or_else(|| item.line.to_string(), |s| format!("{s}-{}", item.line));
            let _ = writeln!(
                out,
                "\n### `{}` lines {lines} ({side} side, {kind})\n",
                item.path
            );
            if !item.code.is_empty() {
                let _ = writeln!(out, "```\n{}\n```\n", item.code.join("\n"));
            }
            let _ = writeln!(out, "{}", item.body.trim());
        }
        if !self.open_threads.is_empty() {
            out.push_str("\n## Open review threads\n");
        }
        for t in &self.open_threads {
            let at = t.line.map_or_else(String::new, |l| format!(" line {l}"));
            let _ = writeln!(out, "\n### `{}`{at}\n", t.path);
            for c in &t.comments {
                let _ = writeln!(
                    out,
                    "- **{}**: {}",
                    c.author,
                    c.body.trim().replace('\n', "\n  ")
                );
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markdown_should_list_code_and_body() {
        let notes = Notes {
            pr: "acme/web#3".to_owned(),
            url: "https://github.com/acme/web/pull/3".to_owned(),
            title: "Fix".to_owned(),
            base: "main".to_owned(),
            head: "fix".to_owned(),
            head_sha: "abc1234".to_owned(),
            items: vec![Item {
                kind: DraftKind::Note,
                path: "src/a.rs".to_owned(),
                side: Side::New,
                start_line: Some(3),
                line: 4,
                code: vec!["let a = 1;".to_owned(), "let b = 2;".to_owned()],
                body: "Rename these.".to_owned(),
            }],
            open_threads: vec![],
        };
        let md = notes.markdown();
        assert!(
            md.contains("### `src/a.rs` lines 3-4 (new side, note)"),
            "{md}"
        );
        assert!(
            md.contains("```\nlet a = 1;\nlet b = 2;\n```\n\nRename these."),
            "{md}"
        );
        assert_eq!(notes.file_stem(), "acme-web-3");
    }
}
