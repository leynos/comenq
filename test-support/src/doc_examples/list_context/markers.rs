//! Parse list markers and their separators.
//!
//! `list_context.rs` uses `list_markers` and `ListMarker` to find the items
//! that start a line or its content, including nested items on the same line.
//! The recognized forms are unordered `-`, `*`, and `+` markers, and ordered
//! `1.` or `1)` markers with one to nine digits. A space or tab separates the
//! marker from its content; a bare marker is an empty item.
//! `consume_whitespace` is shared with the context's column calculations.

use std::iter::Peekable;
use std::str::Chars;

use super::super::fence::MAX_BLOCK_INDENT;

/// One list marker at the start of a line or an item's content.
#[derive(Debug)]
pub(super) struct ListMarker {
    /// Column where the content after this marker begins.
    pub(super) content_column: usize,
    /// Whether the marker line has content after its separator.
    pub(super) has_content: bool,
    /// Whether the content opens a paragraph rather than a heading.
    pub(super) opens_paragraph: bool,
    /// Ordered-list start number, or `None` for an unordered marker.
    pub(super) start: Option<u32>,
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
pub(super) fn list_markers(line: &str) -> Vec<ListMarker> {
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
        let Some((content_column, has_content, can_nest, opens_paragraph)) =
            consume_content_column(&mut characters, marker.column)
        else {
            break;
        };
        markers.push(ListMarker {
            content_column,
            has_content,
            opens_paragraph,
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
pub(super) fn consume_whitespace(
    characters: &mut Peekable<Chars<'_>>,
    mut columns: usize,
) -> usize {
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
) -> Option<(usize, bool, bool, bool)> {
    let content_column = consume_whitespace(characters, marker_end);
    if characters.peek().is_none() {
        // Trailing marker whitespace does not move an empty item's content.
        return Some((marker_end + 1, false, false, false));
    }
    let separator = content_column - marker_end;
    if separator == 0 {
        // Non-empty list content needs a space or tab after the marker.
        return None;
    }
    let opens_paragraph = !starts_atx_heading(characters.clone());
    if separator > 4 {
        // Excess indentation starts an indented code block, not a nested list.
        return Some((marker_end + 1, true, false, false));
    }
    Some((content_column, true, true, opens_paragraph))
}

/// Report whether the remaining content starts with an ATX heading.
fn starts_atx_heading(mut characters: Peekable<Chars<'_>>) -> bool {
    let mut hashes = 0;
    while let Some(&character) = characters.peek() {
        if character != '#' {
            break;
        }
        hashes += 1;
        characters.next();
    }
    if !(1..=6).contains(&hashes) {
        return false;
    }
    match characters.peek() {
        None => true,
        Some(character) => *character == ' ' || *character == '\t',
    }
}
