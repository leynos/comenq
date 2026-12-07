//! Parse fenced blocks and the Markdown containers around them.
//!
//! This module locates opening and closing fences, strips container markers
//! and their indentation, and extracts a fenced block's body with the opening
//! indentation removed.
//!
//! [`Fence`] recognizes an opening or closing run and its info string,
//! `container_fence` and `split_quote` unwrap block-quote and list containers,
//! and `fence_body` collects the body. The parse loop in the parent module
//! uses these while scanning a document.

use std::borrow::Cow;

use super::DocExampleError;

/// Minimum number of marker characters in a fenced block.
const MIN_FENCE_LENGTH: usize = 3;
/// Maximum leading indentation, in columns, for a Markdown block marker.
pub(super) const MAX_BLOCK_INDENT: usize = 3;

/// The marker character, run length, and indentation of a fenced block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Fence {
    /// The fence marker, either a backtick or a tilde.
    marker: char,
    /// Number of marker characters in the opening fence.
    length: usize,
    /// Leading spaces before the opening fence.
    indent: usize,
}

impl Fence {
    /// Parse an opening fence and return it with its language identifier.
    pub(super) fn opening(line: &str) -> Option<(Self, &str)> {
        let indent = leading_spaces(line);
        let trimmed = fence_line(line)?;
        let marker = trimmed.chars().next()?;
        if marker != '`' && marker != '~' {
            return None;
        }
        let length = trimmed.chars().take_while(|ch| *ch == marker).count();
        if length < MIN_FENCE_LENGTH {
            return None;
        }
        let info = trimmed.get(length..)?;
        if marker == '`' && info.contains('`') {
            return None;
        }
        let language = info.split_whitespace().next().unwrap_or_default();
        Some((
            Self {
                marker,
                length,
                indent,
            },
            language,
        ))
    }

    /// Report whether `line` closes this fence.
    fn closes(self, line: &str) -> bool {
        let Some(trimmed) = fence_line(line) else {
            return false;
        };
        let trimmed = trimmed.trim_end_matches([' ', '\t'].as_slice());
        let marker_run = self.marker.to_string().repeat(self.length);
        let Some(remainder) = trimmed.strip_prefix(&marker_run) else {
            return false;
        };
        remainder
            .trim_start_matches(self.marker)
            .chars()
            .all(|character| character == ' ' || character == '\t')
    }
}

/// Count leading spaces.
pub(super) fn leading_spaces(line: &str) -> usize {
    line.chars().take_while(|ch| *ch == ' ').count()
}

/// Return a fence line after at most three leading spaces.
fn fence_line(line: &str) -> Option<&str> {
    let indent = leading_spaces(line);
    if indent > MAX_BLOCK_INDENT {
        return None;
    }
    line.get(indent..)
}

/// Remove up to `indent` leading spaces from a fenced block body line.
fn strip_fence_indent(line: &str, indent: usize) -> &str {
    let removable = leading_spaces(line).min(indent);
    line.get(removable..).unwrap_or(line)
}

/// Report whether a line opens a fence inside a Markdown container.
pub(super) fn container_fence(line: &str) -> bool {
    let Some(rest) = fence_line(line) else {
        return false;
    };
    let mut rest = Cow::Borrowed(rest);
    let mut stripped = false;
    loop {
        let indent = leading_spaces(&rest);
        if indent > MAX_BLOCK_INDENT {
            break;
        }
        let Some(candidate) = rest.get(indent..) else {
            break;
        };
        let next = strip_quote(candidate, indent)
            .or_else(|| strip_list_marker(candidate).map(Cow::Borrowed));
        let Some(after) = next else {
            break;
        };
        rest = Cow::Owned(after.into_owned());
        stripped = true;
    }
    stripped && Fence::opening(&rest).is_some()
}

/// Split a line into its block-quote depth and inner content.
pub(super) fn split_quote(line: &str) -> (usize, String) {
    let mut depth = 0;
    let mut rest = Cow::Borrowed(line);
    loop {
        let indent = leading_spaces(&rest);
        if indent > MAX_BLOCK_INDENT {
            break;
        }
        let Some(candidate) = rest.get(indent..) else {
            break;
        };
        let Some(after) = strip_quote(candidate, indent) else {
            break;
        };
        depth += 1;
        rest = Cow::Owned(after.into_owned());
    }
    (depth, rest.into_owned())
}

/// Strip one block-quote marker and its optional space or tab.
fn strip_quote(line: &str, marker_column: usize) -> Option<Cow<'_, str>> {
    let after = line.strip_prefix('>')?;
    match after.chars().next() {
        Some(' ') => Some(expand_leading_tabs(after.get(1..)?, marker_column + 2)),
        Some('\t') => {
            let width = 4 - (marker_column + 1) % 4;
            let indent = width.saturating_sub(1);
            let content = expand_leading_tabs(after.get(1..)?, marker_column + 1 + width);
            Some(Cow::Owned(format!("{}{}", " ".repeat(indent), content)))
        }
        _ => Some(Cow::Borrowed(after)),
    }
}

/// Expand leading tabs into spaces, using four-column stops from `base_column`.
fn expand_leading_tabs(line: &str, base_column: usize) -> Cow<'_, str> {
    let mut columns = base_column;
    let mut end = 0;
    let mut has_tab = false;
    for (offset, character) in line.char_indices() {
        match character {
            ' ' => columns += 1,
            '\t' => {
                columns += 4 - columns % 4;
                has_tab = true;
            }
            _ => {
                end = offset;
                break;
            }
        }
        end = offset + character.len_utf8();
    }
    if !has_tab {
        return Cow::Borrowed(line);
    }
    let content = line.get(end..).unwrap_or_default();
    Cow::Owned(format!("{}{}", " ".repeat(columns - base_column), content))
}

/// Strip one unordered or ordered list marker and its following separator.
fn strip_list_marker(line: &str) -> Option<&str> {
    let mut characters = line.chars();
    let first = characters.next()?;
    if matches!(first, '-' | '*' | '+') {
        let rest = line.get(1..)?;
        return if rest.is_empty() {
            Some("")
        } else {
            strip_marker_separator(rest)
        };
    }
    if !first.is_ascii_digit() {
        return None;
    }
    let digits = line.chars().take_while(|ch| ch.is_ascii_digit()).count();
    if digits > 9 {
        return None;
    }
    let rest = line.get(digits..)?;
    let after_marker = rest.strip_prefix('.').or_else(|| rest.strip_prefix(')'))?;
    if after_marker.is_empty() {
        return Some("");
    }
    strip_marker_separator(after_marker)
}

/// Strip the mandatory space or tab after a list marker.
fn strip_marker_separator(rest: &str) -> Option<&str> {
    rest.strip_prefix(' ').or_else(|| rest.strip_prefix('\t'))
}

/// Collect the body of a fence and return it with the index after the closing
/// fence.
pub(super) fn fence_body(
    lines: &[&str],
    fence_index: usize,
    fence: Fence,
) -> Result<(String, usize), DocExampleError> {
    let mut body_lines = Vec::new();
    let mut index = fence_index + 1;
    while let Some(line) = lines.get(index) {
        if fence.closes(line) {
            return Ok((body_lines.join("\n"), index + 1));
        }
        body_lines.push(strip_fence_indent(line, fence.indent));
        index += 1;
    }
    Err(DocExampleError::new(
        fence_index + 1,
        "fence is not terminated",
    ))
}
