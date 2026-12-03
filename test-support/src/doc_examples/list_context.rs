//! Track Markdown list context for fenced example detection.
//!
//! A fenced block indented into list-item content only carries the example
//! contract while the item is open. This module follows the block boundaries
//! that open, continue, and close an item, and reports whether a line is a
//! fence inside it.

use std::iter::Peekable;
use std::str::Chars;

use super::{Fence, MAX_BLOCK_INDENT, container_fence};

/// Block state read from the preceding Markdown lines.
///
/// An unindented heading or a blank line followed by unindented text starts a
/// top-level block, while other unindented text without a preceding blank line
/// may lazily continue the item's paragraph.
#[derive(Debug, Default)]
pub(super) struct ListContext {
    /// Whether a list item may still contain following lines.
    in_list: bool,
    /// Whether a blank line separates the current line from preceding content.
    after_blank: bool,
    /// Column where the open list item's content begins.
    content_column: usize,
}

impl ListContext {
    /// Update the context from one Markdown line.
    pub(super) fn update(&mut self, line: &str) {
        let trimmed = line.trim_start();
        if trimmed.is_empty() {
            self.after_blank = true;
            return;
        }
        let is_indented = indentation_columns(line) > MAX_BLOCK_INDENT;
        if !is_indented {
            if let Some(content_column) = list_content_column(line) {
                self.start_item(content_column);
                return;
            }
            if starts_top_level_block(trimmed) {
                self.in_list = false;
                self.after_blank = false;
                return;
            }
        } else if self.in_list
            && let Some(content_column) = list_content_column(line)
        {
            self.start_item(content_column);
            return;
        }
        if line.len() != trimmed.len() {
            // Indented content belongs to the open item, if there is one.
            self.after_blank = false;
            return;
        }
        if self.after_blank {
            // Unindented text after a blank line starts a top-level block.
            self.in_list = false;
        }
        self.after_blank = false;
    }

    /// Report whether `line` is an unmarked fence inside the open item.
    pub(super) fn rejects_fence(&self, line: &str) -> bool {
        self.in_list && indented_fence(line, self.content_column)
    }

    /// Record the start of a list item at `content_column`.
    fn start_item(&mut self, content_column: usize) {
        self.in_list = true;
        self.content_column = content_column;
        self.after_blank = false;
    }
}

/// Report whether an unindented line starts a block that ends a list item.
fn starts_top_level_block(line: &str) -> bool {
    let hashes = line
        .chars()
        .take_while(|character| *character == '#')
        .count();
    if !(1..=6).contains(&hashes) {
        return false;
    }
    match line.get(hashes..).and_then(|rest| rest.chars().next()) {
        None | Some(' ' | '\t') => true,
        Some(_) => false,
    }
}

/// Return the column where a list item's content begins.
fn list_content_column(line: &str) -> Option<usize> {
    let mut characters = line.chars().peekable();
    let marker_start = consume_whitespace(&mut characters, 0);
    let marker_end = consume_marker(&mut characters, marker_start)?;
    consume_content_column(&mut characters, marker_end)
}

/// Consume spaces and tabs, returning the resulting column.
fn consume_whitespace(characters: &mut Peekable<Chars<'_>>, mut columns: usize) -> usize {
    while let Some(&character) = characters.peek() {
        let width = match character {
            ' ' => 1,
            '\t' => 4 - columns % 4,
            _ => break,
        };
        columns += width;
        characters.next();
    }
    columns
}

/// Consume a list marker, returning the column just after it.
fn consume_marker(characters: &mut Peekable<Chars<'_>>, marker_start: usize) -> Option<usize> {
    match characters.next()? {
        '-' | '*' | '+' => Some(marker_start + 1),
        first if first.is_ascii_digit() => {
            let mut digits = marker_start + 1;
            while let Some(&character) = characters.peek() {
                if !character.is_ascii_digit() {
                    break;
                }
                digits += 1;
                characters.next();
            }
            match characters.next()? {
                '.' | ')' => Some(digits + 1),
                _ => None,
            }
        }
        _ => None,
    }
}

/// Consume the marker separator, returning the content column.
fn consume_content_column(
    characters: &mut Peekable<Chars<'_>>,
    marker_end: usize,
) -> Option<usize> {
    let content_column = consume_whitespace(characters, marker_end);
    let separator = content_column - marker_end;
    if separator == 0 {
        return characters.peek().is_none().then_some(marker_end + 1);
    }
    if separator > 4 {
        return Some(marker_end + 1);
    }
    Some(content_column)
}

/// Report whether a line is a fence inside the open list item.
fn indented_fence(line: &str, content_column: usize) -> bool {
    let trimmed = line.trim_start();
    let indentation = indentation_columns(line);
    indentation >= content_column
        && indentation < content_column + 4
        && (Fence::opening(trimmed).is_some() || container_fence(trimmed))
}

/// Count leading whitespace in columns, advancing tabs to four-column stops.
fn indentation_columns(line: &str) -> usize {
    let mut characters = line.chars().peekable();
    consume_whitespace(&mut characters, 0)
}
