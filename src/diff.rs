use std::io::Write as _;
use std::process::{Command, Stdio};

use ratatui::text::{Line, Span};
use serde::{Deserialize, Serialize};

use crate::highlight;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Engine {
    #[default]
    Native,
    Delta,
    Difft,
}

impl Engine {
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Native => "native",
            Self::Delta => "delta",
            Self::Difft => "difft",
        }
    }

    #[must_use]
    pub fn next(self) -> Self {
        match self {
            Self::Native => Self::Delta,
            Self::Delta => Self::Difft,
            Self::Difft => Self::Native,
        }
    }

    #[must_use]
    pub fn fixed_width(self) -> bool {
        self != Self::Native
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Context,
    Added,
    Removed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PatchLine {
    Hunk(String),
    Code {
        kind: Kind,
        old: Option<u32>,
        new: Option<u32>,
        text: String,
    },
}

#[must_use]
pub fn parse_patch(patch: &str) -> Vec<PatchLine> {
    let mut out = Vec::new();
    let (mut old, mut new) = (0_u32, 0_u32);
    for line in patch.lines() {
        if let Some(rest) = line.strip_prefix("@@") {
            if let Some((o, n)) = hunk_starts(rest) {
                (old, new) = (o, n);
            }
            out.push(PatchLine::Hunk(line.to_owned()));
            continue;
        }
        let (kind, text) = match line.chars().next() {
            Some('+') => (Kind::Added, line.get(1..).unwrap_or_default()),
            Some('-') => (Kind::Removed, line.get(1..).unwrap_or_default()),
            Some('\\') => continue,
            Some(' ') => (Kind::Context, line.get(1..).unwrap_or_default()),
            _ => (Kind::Context, line),
        };
        let (o, n) = match kind {
            Kind::Context => (Some(old), Some(new)),
            Kind::Added => (None, Some(new)),
            Kind::Removed => (Some(old), None),
        };
        if o.is_some() {
            old = old.saturating_add(1);
        }
        if n.is_some() {
            new = new.saturating_add(1);
        }
        out.push(PatchLine::Code {
            kind,
            old: o,
            new: n,
            text: text.to_owned(),
        });
    }
    out
}

fn hunk_starts(header: &str) -> Option<(u32, u32)> {
    let mut parts = header.split_whitespace();
    let start = |p: Option<&str>, sign: char| -> Option<u32> {
        p?.strip_prefix(sign)?.split(',').next()?.parse().ok()
    };
    let old = start(parts.next(), '-')?;
    let new = start(parts.next(), '+')?;
    Some((old, new))
}

#[derive(Debug, Clone, PartialEq)]
pub enum Row {
    Hunk(String),
    Code {
        kind: Kind,
        old: Option<u32>,
        new: Option<u32>,
        spans: Vec<Span<'static>>,
    },
    Raw(Line<'static>),
}

#[must_use]
pub fn native(unified: &str, path: &str, lang: Option<&str>) -> Vec<Row> {
    let h = highlight::get();
    let syntax = h.syntax(path, lang);
    let (mut before, mut after) = (h.stream(syntax), h.stream(syntax));
    parse_patch(unified)
        .into_iter()
        .map(|line| match line {
            PatchLine::Hunk(text) => Row::Hunk(text),
            PatchLine::Code {
                kind,
                old,
                new,
                text,
            } => {
                let text = text.replace('\t', "    ");
                let spans = match kind {
                    Kind::Added => after.line(&text),
                    Kind::Removed => before.line(&text),
                    Kind::Context => {
                        let _ = before.line(&text);
                        after.line(&text)
                    }
                };
                Row::Code {
                    kind,
                    old,
                    new,
                    spans,
                }
            }
        })
        .collect()
}

#[derive(Debug, thiserror::Error)]
pub enum ToolError {
    #[error("{0} is not installed")]
    Missing(&'static str),
    #[error("{tool} failed: {message}")]
    Failed { tool: &'static str, message: String },
    #[error("temp files: {0}")]
    Io(#[from] std::io::Error),
}

fn run(tool: &'static str, mut cmd: Command, stdin: Option<&str>) -> Result<Vec<Row>, ToolError> {
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    cmd.stdin(if stdin.is_some() {
        Stdio::piped()
    } else {
        Stdio::null()
    });
    let mut child = cmd.spawn().map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            ToolError::Missing(tool)
        } else {
            ToolError::Io(e)
        }
    })?;
    if let (Some(input), Some(mut pipe)) = (stdin, child.stdin.take()) {
        pipe.write_all(input.as_bytes())?;
    }
    let out = child.wait_with_output()?;
    // difft exits 1 when it found changes, like diff(1).
    if !out.status.success() && out.stdout.is_empty() {
        return Err(ToolError::Failed {
            tool,
            message: String::from_utf8_lossy(&out.stderr)
                .trim()
                .chars()
                .take(200)
                .collect(),
        });
    }
    let text = ansi_to_tui::IntoText::into_text(&out.stdout).map_err(|e| ToolError::Failed {
        tool,
        message: e.to_string(),
    })?;
    Ok(text.lines.into_iter().map(Row::Raw).collect())
}

pub fn delta(
    unified: &str,
    path: &str,
    lang: Option<&str>,
    width: u16,
    split: bool,
) -> Result<Vec<Row>, ToolError> {
    let shown = match lang.and_then(|l| highlight::get().extension_for(l)) {
        Some(ext) => format!("{path}.{ext}"),
        None => path.to_owned(),
    };
    let input =
        format!("diff --git a/{shown} b/{shown}\n--- a/{shown}\n+++ b/{shown}\n{unified}\n");
    let mut cmd = Command::new("delta");
    cmd.arg("--paging=never").arg(format!("--width={width}"));
    if split {
        cmd.arg("--side-by-side");
    }
    run("delta", cmd, Some(&input))
}

pub fn difft(
    old: Option<&str>,
    new: Option<&str>,
    path: &str,
    lang: Option<&str>,
    width: u16,
    split: bool,
) -> Result<Vec<Row>, ToolError> {
    let dir = tempfile::tempdir()?;
    let name = path.rsplit('/').next().unwrap_or("file");
    let write = |side: &str, body: Option<&str>| -> Result<std::path::PathBuf, std::io::Error> {
        let sub = dir.path().join(side);
        std::fs::create_dir_all(&sub)?;
        let file = sub.join(name);
        std::fs::write(&file, body.unwrap_or_default())?;
        Ok(file)
    };
    let (old_file, new_file) = (write("a", old)?, write("b", new)?);
    let mut cmd = Command::new("difft");
    cmd.arg("--color=always")
        .arg(format!("--width={width}"))
        .env("DFT_DISPLAY", if split { "side-by-side" } else { "inline" });
    if let Some(l) = lang {
        cmd.arg(format!("--override=*:{l}"));
    }
    cmd.arg(old_file).arg(new_file);
    run("difft", cmd, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PATCH: &str = "@@ -1,3 +1,4 @@ fn x\n a\n-b\n+B\n+c\n d\n\\ No newline at end of file\n@@ -10,2 +11,2 @@\n x\n-y\n+z";

    fn numbers(lines: &[PatchLine]) -> Vec<(Option<u32>, Option<u32>)> {
        lines
            .iter()
            .filter_map(|l| match l {
                PatchLine::Code { old, new, .. } => Some((*old, *new)),
                PatchLine::Hunk(_) => None,
            })
            .collect()
    }

    #[test]
    fn parse_patch_should_number_both_sides() {
        let lines = parse_patch(PATCH);
        assert_eq!(
            numbers(&lines),
            vec![
                (Some(1), Some(1)),
                (Some(2), None),
                (None, Some(2)),
                (None, Some(3)),
                (Some(3), Some(4)),
                (Some(10), Some(11)),
                (Some(11), None),
                (None, Some(12)),
            ]
        );
        assert_eq!(
            lines
                .iter()
                .filter(|l| matches!(l, PatchLine::Hunk(_)))
                .count(),
            2
        );
    }

    #[test]
    fn native_should_keep_text_and_numbers() {
        let rows = native(PATCH, "x.txt", None);
        let added: Vec<String> = rows
            .iter()
            .filter_map(|r| match r {
                Row::Code {
                    kind: Kind::Added,
                    spans,
                    ..
                } => Some(spans.iter().map(|s| s.content.as_ref()).collect()),
                Row::Code { .. } | Row::Hunk(_) | Row::Raw(_) => None,
            })
            .collect();
        assert_eq!(added, vec!["B", "c", "z"]);
    }

    #[test]
    fn engine_should_cycle_through_all() {
        assert_eq!(Engine::Native.next().next().next(), Engine::Native);
    }
}
