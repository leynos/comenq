//! Track Markdown list context for fenced example detection.
//!
//! A fenced block indented into list-item content only carries the example
//! contract while the item is open. This module follows the block boundaries
//! that open, continue, and close an item, and reports whether a line is a
//! fence inside it.

use std::iter::Peekable;
use std::str::Chars;

use super::fence::{Fence, MAX_BLOCK_INDENT, container_fence};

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
    /// Whether a paragraph is open and could be interrupted by a list.
    paragraph_open: bool,
}

impl ListContext {
    /// Update the context from one Markdown line.
    pub(super) fn update(&mut self, line: &str) {
        let trimmed = line.trim_start();
        if trimmed.is_empty() {
            self.update_blank();
            return;
        }
        self.empty_item = false;
        let indentation = indentation_columns(line);
        if self.update_setext(trimmed, indentation) {
            return;
        }
        if self.update_thematic_break(trimmed, indentation) {
            return;
        }
        if self.update_markers(line, indentation) {
            return;
        }
        if self.update_indented(indentation) {
            return;
        }
        self.update_text(trimmed, indentation);
    }

    /// Consume a blank line.
    fn update_blank(&mut self) {
        if self.empty_item {
            // An empty item may begin with one blank line, not two.
            self.items.pop();
            self.empty_item = false;
        }
        self.after_blank = true;
        self.paragraph_open = false;
    }

    /// Consume a Setext heading underline, if this line is one.
    fn update_setext(&mut self, trimmed: &str, indentation: usize) -> bool {
        if !self.paragraph_open || !is_setext_underline(trimmed) {
            return false;
        }
        self.close_items_above(indentation);
        self.paragraph_open = false;
        self.after_blank = false;
        true
    }

    /// Consume a thematic break, if this line is one.
    fn update_thematic_break(&mut self, trimmed: &str, indentation: usize) -> bool {
        if indentation > MAX_BLOCK_INDENT || !is_thematic_break(trimmed) {
            return false;
        }
        self.close_items_above(indentation);
        self.after_blank = false;
        self.paragraph_open = false;
        true
    }

    /// Consume list markers, if this line starts one or more items.
    fn update_markers(&mut self, line: &str, indentation: usize) -> bool {
        let markers = list_markers(line);
        if !self.can_open_markers(&markers, indentation) {
            return false;
        }
        self.close_items_above(indentation);
        for marker in &markers {
            self.start_item(marker.content_column, marker.has_content);
        }
        self.paragraph_open = markers.last().is_some_and(|marker| marker.has_content);
        true
    }

    /// Consume indented content, if this line is indented.
    fn update_indented(&mut self, indentation: usize) -> bool {
        if indentation <= MAX_BLOCK_INDENT {
            return false;
        }
        if self.after_blank {
            // A post-blank line below an inner item closes that item.
            self.close_items_above(indentation);
        }
        self.after_blank = false;
        self.paragraph_open = false;
        true
    }

    /// Consume ordinary text and update the paragraph state.
    fn update_text(&mut self, trimmed: &str, indentation: usize) {
        let ends = ends_list_item(trimmed);
        if self.after_blank || ends {
            self.close_items_above(indentation);
        }
        self.paragraph_open = !ends;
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

    /// Report whether a container fence on `line` may be recognised.
    pub(super) fn allows_container_fence(&self, line: &str) -> bool {
        match list_markers(line).first() {
            Some(marker) => self.can_interrupt(marker.start),
            None => true,
        }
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

    /// Report whether the first marker may open a list at `indentation`.
    fn can_open_markers(&self, markers: &[ListMarker], indentation: usize) -> bool {
        let Some(first) = markers.first() else {
            return false;
        };
        self.can_start_item(indentation) && self.can_interrupt(first.start)
    }

    /// Report whether a marker may interrupt the open paragraph.
    fn can_interrupt(&self, start: Option<u32>) -> bool {
        !self.paragraph_open || start.is_none() || start == Some(1)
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

/// Report whether a line is a Setext heading underline.
fn is_setext_underline(line: &str) -> bool {
    let trimmed = line.trim_end_matches([' ', '\t'].as_slice());
    let mut characters = trimmed.chars();
    let Some(first) = characters.next() else {
        return false;
    };
    if first != '=' && first != '-' {
        return false;
    }
    characters.all(|character| character == first)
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

/// One list marker at the start of a line or an item's content.
#[derive(Debug)]
struct ListMarker {
    /// Column where the content after this marker begins.
    content_column: usize,
    /// Whether the marker line has content after its separator.
    has_content: bool,
    /// Ordered-list start number, or `None` for an unordered marker.
    start: Option<u32>,
}

/// A consumed list marker.
#[derive(Debug)]
struct Marker {
    /// Column just after the marker.
    column: usize,
    /// Ordered start number, or `None` for an unordered marker.
    start: Option<u32>,
}

/// Return every list marker that starts this line or its item content.
fn list_markers(line: &str) -> Vec<ListMarker> {
    let mut markers = Vec::new();
    let mut characters = line.chars().peekable();
    let mut column = 0;
    loop {
        let marker_start = consume_whitespace(&mut characters, column);
        if !markers.is_empty() && marker_start > column + MAX_BLOCK_INDENT {
            break;
        }
        let Some(marker) = consume_marker(&mut characters, marker_start) else {
            break;
        };
        let Some((content_column, has_content, can_nest)) =
            consume_content_column(&mut characters, marker.column)
        else {
            break;
        };
        markers.push(ListMarker {
            content_column,
            has_content,
            start: marker.start,
        });
        if !has_content || !can_nest {
            break;
        }
        column = content_column;
    }
    markers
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

/// Consume a list marker, returning its end column and start number.
fn consume_marker(characters: &mut Peekable<Chars<'_>>, marker_start: usize) -> Option<Marker> {
    match characters.next()? {
        '-' | '*' | '+' => Some(Marker {
            column: marker_start + 1,
            start: None,
        }),
        first if first.is_ascii_digit() => {
            let mut digits = marker_start + 1;
            let mut value = first as u32 - u32::from(b'0');
            while let Some(&character) = characters.peek() {
                if !character.is_ascii_digit() {
                    break;
                }
                if digits - marker_start >= 9 {
                    return None;
                }
                value = value * 10 + (character as u32 - u32::from(b'0'));
                digits += 1;
                characters.next();
            }
            match characters.next()? {
                '.' | ')' => Some(Marker {
                    column: digits + 1,
                    start: Some(value),
                }),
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
) -> Option<(usize, bool, bool)> {
    let content_column = consume_whitespace(characters, marker_end);
    if characters.peek().is_none() {
        // Trailing marker whitespace does not move an empty item's content.
        return Some((marker_end + 1, false, false));
    }
    let separator = content_column - marker_end;
    if separator == 0 {
        // Non-empty list content needs a space or tab after the marker.
        return None;
    }
    if separator > 4 {
        // Excess indentation starts an indented code block, not a nested list.
        return Some((marker_end + 1, true, false));
    }
    Some((content_column, true, true))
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
