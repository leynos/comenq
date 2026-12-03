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
/// The content columns of the open items form a stack, so a dedented line
/// closes the nested items above it and a fence is judged against the innermost
/// item that still contains it. A blank line followed by unindented text, or an
/// unindented heading or block quote, starts a top-level block; other
/// unindented text without a preceding blank line may lazily continue the
/// item's paragraph.
#[derive(Debug, Default)]
pub(super) struct ListContext {
    /// Content columns of the open list items, outermost first.
    items: Vec<usize>,
    /// Whether a blank line separates the current line from preceding content.
    after_blank: bool,
    /// Whether the innermost item has no content after its marker.
    empty_item: bool,
}

impl ListContext {
    /// Update the context from one Markdown line.
    pub(super) fn update(&mut self, line: &str) {
        let trimmed = line.trim_start();
        if trimmed.is_empty() {
            if self.empty_item {
                // An empty item may begin with one blank line, not two.
                self.items.pop();
                self.empty_item = false;
            }
            self.after_blank = true;
            return;
        }
        self.empty_item = false;
        let indentation = indentation_columns(line);
        if indentation <= MAX_BLOCK_INDENT && is_thematic_break(trimmed) {
            self.close_items_above(indentation);
            self.after_blank = false;
            return;
        }
        if let Some((content_column, has_content)) = list_content_column(line)
            && self.can_start_item(indentation)
        {
            self.close_items_above(indentation);
            self.start_item(content_column, has_content);
            return;
        }
        if indentation > MAX_BLOCK_INDENT {
            if self.after_blank {
                // A post-blank line below an inner item closes that item.
                self.close_items_above(indentation);
            }
            self.after_blank = false;
            return;
        }
        if self.after_blank || ends_list_item(trimmed) {
            self.close_items_above(indentation);
        }
        self.after_blank = false;
    }

    /// Report whether `line` is an unmarked fence inside an open item.
    pub(super) fn rejects_fence(&self, line: &str) -> bool {
        let indentation = indentation_columns(line);
        let Some(content_column) = self.item_column(indentation) else {
            return false;
        };
        indented_fence(line, indentation, content_column)
    }

    /// Close items that a block start at `indentation` does not belong to.
    pub(super) fn ends_block(&mut self, indentation: usize) {
        self.close_items_above(indentation);
        self.after_blank = false;
    }

    /// Report whether a marker at `indentation` begins a list item.
    fn can_start_item(&self, indentation: usize) -> bool {
        match self.item_column(indentation) {
            Some(content_column) => indentation < content_column + 4,
            None => indentation <= MAX_BLOCK_INDENT,
        }
    }

    /// Open a list item whose content starts at `content_column`.
    fn start_item(&mut self, content_column: usize, has_content: bool) {
        self.items.push(content_column);
        self.empty_item = !has_content;
        self.after_blank = false;
    }

    /// Return the innermost open item content column containing `indentation`.
    fn item_column(&self, indentation: usize) -> Option<usize> {
        self.items
            .iter()
            .rev()
            .copied()
            .find(|column| *column <= indentation)
    }

    /// Close every open item that does not contain `indentation`.
    fn close_items_above(&mut self, indentation: usize) {
        while matches!(self.items.last(), Some(&column) if column > indentation) {
            self.items.pop();
        }
    }
}

/// Report whether a line starts a block that cannot continue a paragraph.
fn ends_list_item(line: &str) -> bool {
    is_atx_heading(line) || line.starts_with('>') || line.starts_with("<!--")
}

/// Report whether a line is a thematic break.
fn is_thematic_break(line: &str) -> bool {
    let mut marker = None;
    let mut count = 0;
    for character in line.chars() {
        match character {
            ' ' | '\t' => {}
            '*' | '-' | '_' => {
                if let Some(existing) = marker
                    && existing != character
                {
                    return false;
                }
                marker = Some(character);
                count += 1;
            }
            _ => return false,
        }
    }
    count >= 3
}

/// Report whether a line is an ATX heading.
fn is_atx_heading(line: &str) -> bool {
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

/// Return the content column and whether content follows a list marker.
fn list_content_column(line: &str) -> Option<(usize, bool)> {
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
            if digits - marker_start > 9 {
                return None;
            }
            match characters.next()? {
                '.' | ')' => Some(digits + 1),
                _ => None,
            }
        }
        _ => None,
    }
}

/// Consume the marker separator, returning the content column and whether
/// content follows.
fn consume_content_column(
    characters: &mut Peekable<Chars<'_>>,
    marker_end: usize,
) -> Option<(usize, bool)> {
    let content_column = consume_whitespace(characters, marker_end);
    if characters.peek().is_none() {
        // Trailing marker whitespace does not move an empty item's content.
        return Some((marker_end + 1, false));
    }
    let separator = content_column - marker_end;
    if separator == 0 {
        // Non-empty list content needs a space or tab after the marker.
        return None;
    }
    if separator > 4 {
        return Some((marker_end + 1, true));
    }
    Some((content_column, true))
}

/// Report whether a line is a fence inside the item at `content_column`.
fn indented_fence(line: &str, indentation: usize, content_column: usize) -> bool {
    let trimmed = line.trim_start();
    indentation < content_column + 4
        && (Fence::opening(trimmed).is_some() || container_fence(trimmed))
}

/// Count leading whitespace in columns, advancing tabs to four-column stops.
fn indentation_columns(line: &str) -> usize {
    let mut characters = line.chars().peekable();
    consume_whitespace(&mut characters, 0)
}
